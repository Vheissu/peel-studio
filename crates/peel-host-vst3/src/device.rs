//! [`Vst3Device`]: a VST3 plugin as a `peel_dsp::Device`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use peel_dsp::{
    Device, DeviceDescriptor, DeviceEvent, DeviceKind, EventKind, ParamId, ProcessContext,
};
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{ComPtr, ComWrapper, Interface};

use crate::com::{ComponentHandler, EventList, MemoryStream, ParamChanges, host_context};
use crate::descriptor::{self, DescriptorSpec, ParamSpec};
use crate::error::Vst3Error;
use crate::gui::{
    Editor, PlugFrame, Vst3GuiSize, Vst3Window, platform_type, unpack_size, window_type,
};
use crate::info::Vst3PluginInfo;
use crate::module::Module;
use crate::uid::tuid_of;

mod expression;
use expression::{Expression, Mapping};

/// At most this many parameters are offered; plugins with more keep the
/// rest to their own window.
const MAX_PARAMS: i32 = 16_384;
/// Stepped parameters with at most this many values become choices.
const MAX_CHOICES: i32 = 64;
/// Channels kept for a bus beyond stereo (surround sidechains, say).
const MAX_BUS_CHANNELS: usize = 32;

const TO_PROCESSOR: u8 = 1;
const TO_CONTROLLER: u8 = 2;

struct Slot {
    id: ParamID,
    steps: i32,
    /// Normalised value, as f64 bits.
    value: AtomicU64,
    flags: AtomicU8,
}

impl Slot {
    fn get(&self) -> f64 {
        f64::from_bits(self.value.load(Ordering::Relaxed))
    }

    fn set(&self, v: f64, flags: u8) {
        self.value
            .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.flags.fetch_or(flags, Ordering::AcqRel);
    }

    fn plain(&self, norm: f64) -> f32 {
        if self.steps > 0 {
            (norm * f64::from(self.steps)).round() as f32
        } else {
            norm as f32
        }
    }

    fn norm(&self, plain: f32) -> f64 {
        if self.steps > 0 {
            f64::from(plain) / f64::from(self.steps)
        } else {
            f64::from(plain)
        }
        .clamp(0.0, 1.0)
    }
}

/// What the audio side and the main-thread side of one instance share.
pub(crate) struct Shared {
    slots: Vec<Slot>,
    index: HashMap<ParamID, usize>,
    to_processor: AtomicBool,
    restart: AtomicI32,
    /// The controller changed a value itself since the last idle.
    edited: AtomicBool,
    /// The size the editor last asked for, packed; 0 when none.
    pub(crate) gui_resize: AtomicU64,
}

impl Shared {
    pub(crate) fn controller_edit(&self, id: ParamID, value: f64) {
        if let Some(&i) = self.index.get(&id) {
            self.slots[i].set(value, TO_PROCESSOR);
            self.to_processor.store(true, Ordering::Release);
        }
        self.edited.store(true, Ordering::Release);
    }

    pub(crate) fn restart(&self, flags: i32) {
        self.restart.fetch_or(flags, Ordering::AcqRel);
    }

    fn slot(&self, id: ParamId) -> Option<&Slot> {
        self.index.get(&id).map(|&i| &self.slots[i])
    }
}

/// One plugin instance: its processor, its controller and the library they
/// come from, torn down in the order the SDK asks for.
struct Instance {
    name: String,
    component: ComPtr<IComponent>,
    processor: ComPtr<IAudioProcessor>,
    controller: ComPtr<IEditController>,
    /// The controller is its own object, initialised separately.
    separate: bool,
    points: Option<(ComPtr<IConnectionPoint>, ComPtr<IConnectionPoint>)>,
    _handler: ComWrapper<ComponentHandler>,
    _host: ComPtr<FUnknown>,
    /// Held for every main-thread call into the plugin.
    main: Mutex<()>,
    active: AtomicBool,
    /// The open editor. Taken before `main` when both are held.
    editor: Mutex<Option<Editor>>,
    /// Set to false once an editor was asked for and there was none.
    has_editor: OnceLock<bool>,
    // Dropped last: the objects above live in it.
    _module: Arc<Module>,
}

// The plugin's objects are used from the audio thread (processing) and the
// main thread (everything else, under `main`), which the VST3 threading
// rules allow.
unsafe impl Send for Instance {}
unsafe impl Sync for Instance {}

impl Instance {
    fn lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.main.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stop(&self) {
        if self.active.swap(false, Ordering::AcqRel) {
            unsafe {
                self.processor.setProcessing(0);
                self.component.setActive(0);
            }
        }
    }

    fn save_state(&self) -> Result<Vec<u8>, Vst3Error> {
        let _main = self.lock();
        let read = |f: &dyn Fn(*mut IBStream) -> tresult| -> Result<Vec<u8>, Vst3Error> {
            let stream = MemoryStream::new(Vec::new());
            let ptr = stream.as_com_ref::<IBStream>().expect("a stream").as_ptr();
            match f(ptr) {
                r if r == kResultOk || r == kNotImplemented => Ok(stream.bytes()),
                r => Err(Vst3Error::State(format!(
                    "{} could not save its state ({r})",
                    self.name
                ))),
            }
        };
        let component = read(&|s| unsafe { self.component.getState(s) })?;
        let controller = read(&|s| unsafe { self.controller.getState(s) }).unwrap_or_default();
        Ok(pack(&component, &controller))
    }

    fn load_state(&self, data: &[u8]) -> Result<(), Vst3Error> {
        let (component, controller) =
            unpack(data).ok_or_else(|| Vst3Error::State("not a VST3 state".into()))?;
        let _main = self.lock();
        let stream = |bytes: &[u8]| MemoryStream::new(bytes.to_vec());
        let s = stream(component);
        let r = unsafe {
            self.component
                .setState(s.as_com_ref::<IBStream>().expect("a stream").as_ptr())
        };
        if r != kResultOk && r != kNotImplemented {
            return Err(Vst3Error::State(format!(
                "{} refused its saved state ({r})",
                self.name
            )));
        }
        // The controller hears the processor's state, then its own.
        let s = stream(component);
        unsafe {
            self.controller
                .setComponentState(s.as_com_ref::<IBStream>().expect("a stream").as_ptr())
        };
        if !controller.is_empty() {
            let s = stream(controller);
            unsafe {
                self.controller
                    .setState(s.as_com_ref::<IBStream>().expect("a stream").as_ptr())
            };
        }
        Ok(())
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // The editor goes before anything it could reach.
        if let Some(editor) = self
            .editor
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            editor.close();
        }
        self.stop();
        unsafe {
            if let Some((a, b)) = &self.points {
                a.disconnect(b.as_ptr());
                b.disconnect(a.as_ptr());
            }
            self.controller.setComponentHandler(std::ptr::null_mut());
            if self.separate {
                self.controller.terminate();
            }
            self.component.terminate();
        }
    }
}

const MAGIC: &[u8; 4] = b"PV3S";

/// Both states in one blob: magic, then each as a length and its bytes.
fn pack(component: &[u8], controller: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + component.len() + controller.len());
    out.extend_from_slice(MAGIC);
    for part in [component, controller] {
        out.extend_from_slice(&(part.len() as u32).to_le_bytes());
        out.extend_from_slice(part);
    }
    out
}

fn unpack(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let rest = data.strip_prefix(MAGIC)?;
    fn take(b: &[u8]) -> Option<(&[u8], &[u8])> {
        let n = u32::from_le_bytes(b.get(..4)?.try_into().ok()?) as usize;
        let body = b.get(4..4 + n)?;
        Some((body, &b[4 + n..]))
    }
    let (component, rest) = take(rest)?;
    let (controller, _) = take(rest)?;
    Some((component, controller))
}

fn wide(chars: &[TChar]) -> String {
    let end = chars.iter().position(|&c| c == 0).unwrap_or(chars.len());
    String::from_utf16_lossy(&chars[..end].iter().map(|&c| c as u16).collect::<Vec<_>>())
}

fn channels_of(arr: SpeakerArrangement) -> usize {
    (arr.count_ones() as usize).min(MAX_BUS_CHANNELS)
}

/// Buffers for one direction's audio buses, made once per `prepare`.
#[derive(Default)]
struct Buses {
    data: Vec<Vec<Vec<f32>>>,
    ptrs: Vec<Vec<*mut f32>>,
    buffers: Vec<AudioBusBuffers>,
}

impl Buses {
    fn new(channels: &[usize], frames: usize) -> Buses {
        let mut data: Vec<Vec<Vec<f32>>> = channels
            .iter()
            .map(|&n| vec![vec![0.0; frames]; n])
            .collect();
        let mut ptrs: Vec<Vec<*mut f32>> = data
            .iter_mut()
            .map(|b| b.iter_mut().map(|c| c.as_mut_ptr()).collect())
            .collect();
        let buffers = ptrs
            .iter_mut()
            .map(|p| {
                let mut b: AudioBusBuffers = unsafe { std::mem::zeroed() };
                b.numChannels = p.len() as i32;
                b.__field0.channelBuffers32 = p.as_mut_ptr();
                b
            })
            .collect();
        Buses {
            data,
            ptrs,
            buffers,
        }
    }
}

/// A VST3 plugin as a [`Device`].
pub struct Vst3Device {
    inst: Arc<Instance>,
    shared: Arc<Shared>,
    descriptor: &'static DeviceDescriptor,
    instrument: bool,
    in_channels: Vec<usize>,
    out_channels: Vec<usize>,
    inputs: Buses,
    outputs: Buses,
    in_changes: ComWrapper<ParamChanges>,
    out_changes: ComWrapper<ParamChanges>,
    events: ComWrapper<EventList>,
    sample_rate: f32,
    max_block: usize,
    offline: bool,
    samples: i64,
    /// Notes held and performance expression.
    expression: Expression,
    latency: u32,
    tail: Option<f32>,
}

// Raw buffer pointers point into the device's own buffers.
unsafe impl Send for Vst3Device {}

impl Vst3Device {
    /// Creates, connects and starts the plugin `info` describes. Main
    /// thread; run it off the audio thread.
    pub fn load(
        info: &Vst3PluginInfo,
        sample_rate: f32,
        max_block: usize,
    ) -> Result<Vst3Device, Vst3Error> {
        let module = Module::load(&info.path)?;
        let fail = |what: &str| Vst3Error::Plugin {
            name: info.name.clone(),
            what: what.to_string(),
        };
        let cid = tuid_of(&info.id).ok_or_else(|| Vst3Error::PluginNotFound {
            path: info.path.clone(),
            id: info.id.clone(),
        })?;
        let factory = module.factory();
        let create = |cid: &TUID, iid: &vst3::com_scrape_types::Guid| -> Option<ComPtr<FUnknown>> {
            let mut obj = std::ptr::null_mut();
            let r = unsafe { factory.createInstance(cid.as_ptr(), iid.as_ptr().cast(), &mut obj) };
            (r == kResultOk)
                .then(|| unsafe { ComPtr::from_raw(obj.cast::<FUnknown>()) })
                .flatten()
        };
        let component = create(&cid, &IComponent::IID)
            .and_then(|o| o.cast::<IComponent>())
            .ok_or_else(|| Vst3Error::PluginNotFound {
                path: info.path.clone(),
                id: info.id.clone(),
            })?;
        let host = host_context();
        if unsafe { component.initialize(host.as_ptr()) } != kResultOk {
            return Err(fail("failed to initialise"));
        }
        let terminate = |c: &ComPtr<IComponent>| unsafe {
            c.terminate();
        };
        let Some(processor) = component.cast::<IAudioProcessor>() else {
            terminate(&component);
            return Err(fail("has no audio processor"));
        };
        // The controller is either the component itself or a class of its
        // own, which then needs initialising and connecting.
        let (controller, separate) = match component.cast::<IEditController>() {
            Some(c) => (c, false),
            None => {
                let mut ccid: TUID = [0; 16];
                let made = (unsafe { component.getControllerClassId(&mut ccid) } == kResultOk)
                    .then(|| create(&ccid, &IEditController::IID))
                    .flatten()
                    .and_then(|o| o.cast::<IEditController>());
                let Some(c) = made else {
                    terminate(&component);
                    return Err(fail("has no edit controller"));
                };
                if unsafe { c.initialize(host.as_ptr()) } != kResultOk {
                    terminate(&component);
                    return Err(fail("its controller failed to initialise"));
                }
                (c, true)
            }
        };
        let points = if separate {
            match (
                component.cast::<IConnectionPoint>(),
                controller.cast::<IConnectionPoint>(),
            ) {
                (Some(a), Some(b)) => unsafe {
                    a.connect(b.as_ptr());
                    b.connect(a.as_ptr());
                    Some((a, b))
                },
                _ => None,
            }
        } else {
            None
        };
        // The controller starts from the processor's state.
        {
            let s = MemoryStream::new(Vec::new());
            let p = s.as_com_ref::<IBStream>().expect("a stream").as_ptr();
            if unsafe { component.getState(p) } == kResultOk {
                let s = MemoryStream::new(s.bytes());
                unsafe {
                    controller
                        .setComponentState(s.as_com_ref::<IBStream>().expect("a stream").as_ptr())
                };
            }
        }
        let instrument = info.instrument;
        let specs = read_params(&controller, unsafe { controller.getParameterCount() });
        let shared = Arc::new(Shared {
            slots: specs
                .iter()
                .map(|p| Slot {
                    id: p.id,
                    steps: p.steps,
                    value: AtomicU64::new(unsafe { controller.getParamNormalized(p.id) }.to_bits()),
                    flags: AtomicU8::new(0),
                })
                .collect(),
            index: specs.iter().enumerate().map(|(i, p)| (p.id, i)).collect(),
            to_processor: AtomicBool::new(false),
            restart: AtomicI32::new(0),
            edited: AtomicBool::new(false),
            gui_resize: AtomicU64::new(0),
        });
        let handler = ComWrapper::new(ComponentHandler {
            shared: shared.clone(),
        });
        unsafe {
            controller.setComponentHandler(
                handler
                    .as_com_ref::<IComponentHandler>()
                    .expect("a handler")
                    .as_ptr(),
            )
        };
        let mapping = read_mapping(&controller);
        let mut ids: Vec<ParamID> = specs.iter().map(|p| p.id).collect();
        for id in mapping.params() {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        let descriptor = descriptor::intern(DescriptorSpec {
            type_id: info.type_id(),
            name: info.name.clone(),
            description: format!("{} by {}", info.name, info.vendor),
            kind: if instrument {
                DeviceKind::Instrument
            } else {
                DeviceKind::Effect
            },
            params: specs,
        });
        let inst = Arc::new(Instance {
            name: info.name.clone(),
            component,
            processor,
            controller,
            separate,
            points,
            _handler: handler,
            _host: host,
            main: Mutex::new(()),
            active: AtomicBool::new(false),
            editor: Mutex::new(None),
            has_editor: OnceLock::new(),
            _module: module,
        });
        let (in_channels, out_channels) = arrange(&inst);
        if out_channels.first().copied().unwrap_or(0) == 0 {
            return Err(fail("has no audio output"));
        }
        let mut dev = Vst3Device {
            inst,
            shared,
            descriptor,
            instrument,
            in_channels,
            out_channels,
            inputs: Buses::default(),
            outputs: Buses::default(),
            in_changes: ParamChanges::new(&ids),
            out_changes: ParamChanges::new(&ids),
            events: EventList::new(),
            sample_rate,
            max_block,
            offline: false,
            samples: 0,
            expression: Expression::new(mapping),
            latency: 0,
            tail: Some(0.0),
        };
        dev.start()?;
        Ok(dev)
    }

    /// The main-thread side of this instance.
    pub fn handle(&self) -> Vst3Handle {
        Vst3Handle {
            inst: self.inst.clone(),
            shared: self.shared.clone(),
            descriptor: self.descriptor,
        }
    }

    /// Renders faster than real time from now on (an export).
    pub fn set_offline_render(&mut self, offline: bool) {
        if self.offline != offline {
            self.offline = offline;
            let _ = self.start();
        }
    }

    pub fn load_state(&self, data: &[u8]) -> Result<(), Vst3Error> {
        self.inst.load_state(data)?;
        self.handle().refresh();
        Ok(())
    }

    fn start(&mut self) -> Result<(), Vst3Error> {
        let inst = &self.inst;
        let _main = inst.lock();
        inst.stop();
        let mut setup = ProcessSetup {
            processMode: if self.offline {
                ProcessModes_::kOffline
            } else {
                ProcessModes_::kRealtime
            } as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            maxSamplesPerBlock: self.max_block as i32,
            sampleRate: f64::from(self.sample_rate),
        };
        if unsafe { inst.processor.setupProcessing(&mut setup) } != kResultOk {
            return Err(Vst3Error::Plugin {
                name: inst.name.clone(),
                what: format!("cannot run at {} Hz", self.sample_rate),
            });
        }
        self.inputs = Buses::new(&self.in_channels, self.max_block);
        self.outputs = Buses::new(&self.out_channels, self.max_block);
        unsafe {
            inst.component.setActive(1);
            inst.processor.setProcessing(1);
        }
        inst.active.store(true, Ordering::Release);
        self.latency = unsafe { inst.processor.getLatencySamples() };
        self.expression.replay();
        let tail = unsafe { inst.processor.getTailSamples() };
        self.tail = (tail != kInfiniteTail).then(|| tail as f32 / self.sample_rate.max(1.0));
        Ok(())
    }

    fn event(&mut self, offset: u32, kind: &EventKind) {
        match *kind {
            EventKind::AllNotesOff => self.release_all(offset),
            EventKind::AllSoundOff => {
                self.release_all(offset);
                self.clear_expression();
            }
            EventKind::NoteOn {
                key,
                velocity,
                voice,
            } => self.note_on(offset, key, velocity, voice),
            EventKind::NoteOff {
                key,
                velocity,
                voice,
            } => self.note_off(offset, key, velocity, voice),
            EventKind::Param { id, value } => {
                if let Some(slot) = self.shared.slot(id) {
                    let norm = slot.norm(value);
                    slot.set(norm, TO_CONTROLLER);
                    self.in_changes.add(slot.id, offset as i32, norm);
                }
            }
            _ => {
                self.expression_event(offset, kind);
            }
        }
    }
}

impl Vst3Device {
    /// Processes one block of at most `max_block` frames; `events` are
    /// those inside it, with offsets counted from `base`.
    fn render(
        &mut self,
        ctx: &ProcessContext,
        events: &[DeviceEvent],
        base: u32,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let frames = left.len().min(right.len()).min(self.max_block);
        if !self.inst.active.load(Ordering::Acquire) || self.outputs.buffers.is_empty() {
            left.fill(0.0);
            right.fill(0.0);
            return;
        }
        self.in_changes.clear();
        self.out_changes.clear();
        self.events.clear();
        if self.shared.to_processor.swap(false, Ordering::AcqRel) {
            for slot in &self.shared.slots {
                if slot.flags.fetch_and(!TO_PROCESSOR, Ordering::AcqRel) & TO_PROCESSOR != 0 {
                    self.in_changes.add(slot.id, 0, slot.get());
                }
            }
        }
        self.flush_expression();
        for e in events {
            if matches!(e.kind, EventKind::AllSoundOff) {
                // A panic also clears tails.
                self.reset();
            }
            let at = e
                .offset
                .saturating_sub(base)
                .min(frames.saturating_sub(1) as u32);
            self.event(at, &e.kind);
        }
        // Main input from the track; other inputs silent.
        for (b, bus) in self.inputs.data.iter_mut().enumerate() {
            for (c, ch) in bus.iter_mut().enumerate() {
                let ch = &mut ch[..frames];
                match (b, bus_width(&self.in_channels, b), c) {
                    (0, 1, 0) => ch
                        .iter_mut()
                        .zip(left.iter().zip(right.iter()))
                        .for_each(|(o, (l, r))| *o = 0.5 * (l + r)),
                    (0, _, 0) => ch.copy_from_slice(&left[..frames]),
                    (0, _, 1) => ch.copy_from_slice(&right[..frames]),
                    _ => ch.fill(0.0),
                }
            }
        }
        for (b, buf) in self.inputs.buffers.iter_mut().enumerate() {
            buf.numChannels = self.inputs.ptrs[b].len() as i32;
            buf.silenceFlags = 0;
        }
        for (b, buf) in self.outputs.buffers.iter_mut().enumerate() {
            buf.numChannels = self.outputs.ptrs[b].len() as i32;
            buf.silenceFlags = 0;
        }
        let mut context: vst3::Steinberg::Vst::ProcessContext = unsafe { std::mem::zeroed() };
        {
            use vst3::Steinberg::Vst::ProcessContext_::StatesAndFlags_::*;
            context.state = (kTempoValid
                | kProjectTimeMusicValid
                | if ctx.playing { kPlaying } else { 0 }) as u32;
            context.sampleRate = f64::from(ctx.sample_rate);
            context.projectTimeSamples = self.samples;
            context.projectTimeMusic = ctx.beat_position;
            context.tempo = ctx.tempo_bpm;
            context.timeSigNumerator = 4;
            context.timeSigDenominator = 4;
        }
        let mut data = ProcessData {
            processMode: if self.offline {
                ProcessModes_::kOffline
            } else {
                ProcessModes_::kRealtime
            } as i32,
            symbolicSampleSize: SymbolicSampleSizes_::kSample32 as i32,
            numSamples: frames as i32,
            numInputs: self.inputs.buffers.len() as i32,
            numOutputs: self.outputs.buffers.len() as i32,
            inputs: if self.inputs.buffers.is_empty() {
                std::ptr::null_mut()
            } else {
                self.inputs.buffers.as_mut_ptr()
            },
            outputs: self.outputs.buffers.as_mut_ptr(),
            inputParameterChanges: self
                .in_changes
                .as_com_ref::<IParameterChanges>()
                .map_or(std::ptr::null_mut(), |c| c.as_ptr()),
            outputParameterChanges: self
                .out_changes
                .as_com_ref::<IParameterChanges>()
                .map_or(std::ptr::null_mut(), |c| c.as_ptr()),
            inputEvents: if self.instrument {
                self.events
                    .as_com_ref::<IEventList>()
                    .map_or(std::ptr::null_mut(), |e| e.as_ptr())
            } else {
                std::ptr::null_mut()
            },
            outputEvents: std::ptr::null_mut(),
            processContext: &mut context,
        };
        unsafe { self.inst.processor.process(&mut data) };
        let out = &self.outputs.data[0];
        match out.len() {
            0 => {
                left.fill(0.0);
                right.fill(0.0);
            }
            1 => {
                left[..frames].copy_from_slice(&out[0][..frames]);
                right[..frames].copy_from_slice(&out[0][..frames]);
            }
            _ => {
                left[..frames].copy_from_slice(&out[0][..frames]);
                right[..frames].copy_from_slice(&out[1][..frames]);
            }
        }
        let shared = &self.shared;
        self.out_changes.last_values(|id, v| {
            if let Some(slot) = shared.slot(id) {
                slot.set(v, TO_CONTROLLER);
            }
        });
        self.samples += frames as i64;
    }
}

/// Asks for stereo main buses and returns each bus's channel count, with
/// buses beyond the main ones switched off.
fn arrange(inst: &Instance) -> (Vec<usize>, Vec<usize>) {
    let audio = MediaTypes_::kAudio as MediaType;
    let count = |dir| unsafe { inst.component.getBusCount(audio, dir as BusDirection) }.max(0);
    let (ins, outs) = (
        count(BusDirections_::kInput),
        count(BusDirections_::kOutput),
    );
    unsafe {
        for (dir, n) in [
            (BusDirections_::kInput, ins),
            (BusDirections_::kOutput, outs),
        ] {
            for i in 0..n {
                inst.component
                    .activateBus(audio, dir as BusDirection, i, u8::from(i == 0));
            }
        }
        let events = MediaTypes_::kEvent as MediaType;
        for i in 0..inst
            .component
            .getBusCount(events, BusDirections_::kInput as BusDirection)
            .max(0)
        {
            inst.component.activateBus(
                events,
                BusDirections_::kInput as BusDirection,
                i,
                u8::from(i == 0),
            );
        }
    }
    let current = |dir, n: i32| -> Vec<SpeakerArrangement> {
        (0..n)
            .map(|i| {
                let mut a: SpeakerArrangement = 0;
                unsafe {
                    inst.processor
                        .getBusArrangement(dir as BusDirection, i, &mut a)
                };
                a
            })
            .collect()
    };
    let mut want_in = current(BusDirections_::kInput, ins);
    let mut want_out = current(BusDirections_::kOutput, outs);
    if let Some(a) = want_in.first_mut() {
        *a = SpeakerArr::kStereo;
    }
    if let Some(a) = want_out.first_mut() {
        *a = SpeakerArr::kStereo;
    }
    // A plugin that will not take stereo keeps its own layout (mono, say),
    // which processing adapts to.
    unsafe {
        inst.processor
            .setBusArrangements(want_in.as_mut_ptr(), ins, want_out.as_mut_ptr(), outs);
    }
    let channels = |dir, n| {
        current(dir, n)
            .into_iter()
            .map(channels_of)
            .collect::<Vec<_>>()
    };
    (
        channels(BusDirections_::kInput, ins),
        channels(BusDirections_::kOutput, outs),
    )
}

/// The controller's parameters worth offering: not hidden, not read-only,
/// and not program changes, which would load a program over the state a
/// project restores when the saved values are sent again.
/// The parameters MIDI pitch bend, aftertouch and controllers come to, and the note
/// expressions the plugin takes, on its first event bus and channel.
fn read_mapping(controller: &ComPtr<IEditController>) -> Mapping {
    let mut map = Mapping::default();
    if let Some(midi) = controller.cast::<IMidiMapping>() {
        let assigned = |number: u32| {
            let mut id: ParamID = 0;
            let r =
                unsafe { midi.getMidiControllerAssignment(0, 0, number as CtrlNumber, &mut id) };
            (r == kResultTrue).then_some(id)
        };
        map.bend = assigned(ControllerNumbers_::kPitchBend as u32);
        map.pressure = assigned(ControllerNumbers_::kAfterTouch as u32);
        for (number, slot) in map.controllers.iter_mut().enumerate() {
            *slot = assigned(number as u32);
        }
    }
    if let Some(notes) = controller.cast::<INoteExpressionController>() {
        let count = unsafe { notes.getNoteExpressionCount(0, 0) }.clamp(0, 1024);
        for i in 0..count {
            let mut info: NoteExpressionTypeInfo = unsafe { std::mem::zeroed() };
            if unsafe { notes.getNoteExpressionInfo(0, 0, i, &mut info) } != kResultOk {
                continue;
            }
            let is = |t: NoteExpressionTypeIDs| info.typeId == t as NoteExpressionTypeID;
            map.tuning |= is(NoteExpressionTypeIDs_::kTuningTypeID);
            map.brightness |= is(NoteExpressionTypeIDs_::kBrightnessTypeID);
        }
    }
    map
}

fn read_params(controller: &ComPtr<IEditController>, count: i32) -> Vec<ParamSpec> {
    use ParameterInfo_::ParameterFlags_::*;
    let mut out = Vec::new();
    for i in 0..count.min(MAX_PARAMS) {
        let mut p: ParameterInfo = unsafe { std::mem::zeroed() };
        if unsafe { controller.getParameterInfo(i, &mut p) } != kResultOk {
            continue;
        }
        if p.flags & (kIsHidden | kIsReadOnly | kIsProgramChange) as i32 != 0 {
            continue;
        }
        let steps = p.stepCount.max(0);
        let choices = if steps > 0 && steps < MAX_CHOICES {
            (0..=steps)
                .map(|s| {
                    let mut text: String128 = [0; 128];
                    let norm = f64::from(s) / f64::from(steps);
                    if unsafe { controller.getParamStringByValue(p.id, norm, &mut text) }
                        == kResultOk
                    {
                        wide(&text)
                    } else {
                        s.to_string()
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        let default = if steps > 0 {
            (p.defaultNormalizedValue * f64::from(steps)).round() as f32
        } else {
            p.defaultNormalizedValue.clamp(0.0, 1.0) as f32
        };
        let title = wide(&p.title);
        out.push(ParamSpec {
            id: p.id,
            name: if title.is_empty() {
                p.id.to_string()
            } else {
                title
            },
            group: String::new(),
            steps,
            default,
            automatable: p.flags & kCanAutomate as i32 != 0,
            choices,
        });
    }
    out
}

impl Device for Vst3Device {
    fn descriptor(&self) -> &'static DeviceDescriptor {
        self.descriptor
    }

    fn prepare(&mut self, sample_rate: f32, max_block: usize) {
        self.sample_rate = sample_rate;
        self.max_block = max_block;
        if let Err(e) = self.start() {
            log::warn!("{e}");
        }
    }

    fn reset(&mut self) {
        if self.inst.active.load(Ordering::Acquire) {
            unsafe {
                self.inst.processor.setProcessing(0);
                self.inst.processor.setProcessing(1);
            }
        }
        self.expression.replay();
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        if let Some(slot) = self.shared.slot(id) {
            slot.set(slot.norm(value), TO_CONTROLLER | TO_PROCESSOR);
            self.shared.to_processor.store(true, Ordering::Release);
        }
    }

    fn param(&self, id: ParamId) -> f32 {
        match self.shared.slot(id) {
            Some(slot) => slot.plain(slot.get()),
            None => self.descriptor.param(id).map_or(0.0, |p| p.default),
        }
    }

    fn process(
        &mut self,
        ctx: &ProcessContext,
        events: &[DeviceEvent],
        left: &mut [f32],
        right: &mut [f32],
    ) {
        // Blocks longer than the plugin was prepared for go in pieces.
        let frames = left.len().min(right.len());
        let step = self.max_block.max(1);
        let mut start = 0;
        while start < frames {
            let n = step.min(frames - start);
            let (lo, hi) = (start as u32, (start + n) as u32);
            let a = events.partition_point(|e| e.offset < lo);
            let b = if start + n >= frames {
                events.len()
            } else {
                events.partition_point(|e| e.offset < hi)
            };
            let mut piece = *ctx;
            piece.beat_position += start as f64 / f64::from(ctx.samples_per_beat().max(1.0));
            self.render(
                &piece,
                &events[a..b],
                lo,
                &mut left[start..start + n],
                &mut right[start..start + n],
            );
            start += n;
        }
    }

    fn latency(&self) -> u32 {
        self.latency
    }

    fn tail_seconds(&self) -> Option<f32> {
        self.tail
    }
}

fn bus_width(channels: &[usize], bus: usize) -> usize {
    channels.get(bus).copied().unwrap_or(0)
}

/// What one [`Vst3Handle::idle`] found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Vst3Idle {
    /// The plugin asked to be set up again (its buses or latency changed).
    pub restart_requested: bool,
    /// Its controller changed parameter values itself.
    pub params_changed: bool,
    /// It has changes to save.
    pub state_dirty: bool,
    pub latency_changed: bool,
    /// The editor asked for its window to be this size (in the units of
    /// [`Vst3GuiSize`]) and has taken it; resize the window to match.
    pub gui_resize: Option<(u32, u32)>,
}

/// The main-thread side of a [`Vst3Device`]: its controller, state and
/// parameter text.
#[derive(Clone)]
pub struct Vst3Handle {
    inst: Arc<Instance>,
    shared: Arc<Shared>,
    descriptor: &'static DeviceDescriptor,
}

impl Vst3Handle {
    pub fn descriptor(&self) -> &'static DeviceDescriptor {
        self.descriptor
    }

    pub fn name(&self) -> &str {
        &self.inst.name
    }

    /// The current value of a parameter, as the descriptor counts it.
    pub fn param(&self, id: ParamId) -> Option<f32> {
        self.shared.slot(id).map(|s| s.plain(s.get()))
    }

    /// The plugin's own text for `value` of parameter `id`.
    pub fn param_text(&self, id: ParamId, value: f32) -> Option<String> {
        let slot = self.shared.slot(id)?;
        let _main = self.inst.lock();
        let mut text: String128 = [0; 128];
        let r = unsafe {
            self.inst
                .controller
                .getParamStringByValue(slot.id, slot.norm(value), &mut text)
        };
        (r == kResultOk).then(|| wide(&text))
    }

    /// Main-thread housekeeping; call once a frame.
    pub fn idle(&self) -> Vst3Idle {
        let mut out = Vst3Idle::default();
        let _main = self.inst.lock();
        for slot in &self.shared.slots {
            if slot.flags.fetch_and(!TO_CONTROLLER, Ordering::AcqRel) & TO_CONTROLLER != 0 {
                unsafe { self.inst.controller.setParamNormalized(slot.id, slot.get()) };
            }
        }
        let flags = self.shared.restart.swap(0, Ordering::AcqRel);
        if flags & (RestartFlags_::kReloadComponent | RestartFlags_::kIoChanged) as i32 != 0 {
            out.restart_requested = true;
        }
        if flags & RestartFlags_::kLatencyChanged as i32 != 0 {
            out.latency_changed = true;
            out.restart_requested = true;
        }
        if flags & RestartFlags_::kParamValuesChanged as i32 != 0 {
            self.read_values();
            out.params_changed = true;
        }
        if self.shared.edited.swap(false, Ordering::AcqRel) {
            out.params_changed = true;
            out.state_dirty = true;
        }
        out.gui_resize = unpack_size(self.shared.gui_resize.swap(0, Ordering::AcqRel));
        out
    }

    fn read_values(&self) {
        for slot in &self.shared.slots {
            let v = unsafe { self.inst.controller.getParamNormalized(slot.id) };
            slot.value
                .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
    }

    fn refresh(&self) {
        let _main = self.inst.lock();
        self.read_values();
    }

    /// Both halves of the plugin's state in one blob.
    pub fn save_state(&self) -> Result<Vec<u8>, Vst3Error> {
        self.inst.save_state()
    }

    pub fn load_state(&self, data: &[u8]) -> Result<(), Vst3Error> {
        self.inst.load_state(data)?;
        self.refresh();
        Ok(())
    }

    fn editor(&self) -> MutexGuard<'_, Option<Editor>> {
        self.inst
            .editor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the plugin may have an editor that embeds here: true on
    /// macOS and Windows until an attempt to open one finds none. Creating
    /// a view to find out costs some plugins their whole editor, so it is
    /// not asked ahead of time.
    pub fn has_editor(&self) -> bool {
        platform_type().is_some() && self.inst.has_editor.get() != Some(&false)
    }

    /// Opens the plugin's editor in `parent`. `scale` is the display's
    /// pixels per point, which the editor is told on Windows.
    pub fn open_editor(&self, parent: Vst3Window, scale: f64) -> Result<Vst3GuiSize, Vst3Error> {
        let fail = |what: &str| Vst3Error::Plugin {
            name: self.inst.name.clone(),
            what: what.to_string(),
        };
        let mut editor = self.editor();
        if editor.is_some() {
            return Err(fail("its window is already open"));
        }
        let (kind, native) = window_type(parent);
        let _main = self.inst.lock();
        let view = unsafe { self.inst.controller.createView(ViewType::kEditor) };
        let none = |what: &str| {
            let _ = self.inst.has_editor.set(false);
            fail(what)
        };
        let view = unsafe { ComPtr::<IPlugView>::from_raw(view) }
            .ok_or_else(|| none("it has no window"))?;
        unsafe {
            if view.isPlatformTypeSupported(kind.as_ptr()) != kResultTrue {
                return Err(none("its window cannot embed here"));
            }
            let frame = ComWrapper::new(PlugFrame {
                shared: self.shared.clone(),
            });
            let frame_ptr = frame.as_com_ref::<IPlugFrame>().expect("a frame").as_ptr();
            view.setFrame(frame_ptr);
            if !cfg!(target_os = "macos")
                && let Some(scaled) = view.cast::<IPlugViewContentScaleSupport>()
            {
                scaled.setContentScaleFactor(scale as f32);
            }
            if view.attached(native, kind.as_ptr()) != kResultOk {
                view.setFrame(std::ptr::null_mut());
                return Err(fail("it could not attach to the window"));
            }
            let open = Editor {
                view,
                _frame: frame,
            };
            let Some((width, height)) = open.size() else {
                open.close();
                return Err(fail("it did not give its window a size"));
            };
            let resizable = open.resizable();
            // A size asked for while attaching is the one just read.
            self.shared.gui_resize.store(0, Ordering::Release);
            *editor = Some(open);
            Ok(Vst3GuiSize {
                width,
                height,
                resizable,
            })
        }
    }

    /// Closes the editor, if open. Call this before its window goes.
    pub fn close_editor(&self) {
        let mut editor = self.editor();
        if let Some(open) = editor.take() {
            let _main = self.inst.lock();
            open.close();
        }
    }

    pub fn editor_is_open(&self) -> bool {
        self.editor().is_some()
    }

    /// Fits the editor to `width` × `height` as far as it allows and
    /// returns the size it took, or `None` when it cannot be resized.
    pub fn set_editor_size(&self, width: u32, height: u32) -> Option<(u32, u32)> {
        let editor = self.editor();
        let _main = self.inst.lock();
        editor.as_ref()?.set_size(width, height)
    }

    /// The editor's current size, while open.
    pub fn editor_size(&self) -> Option<(u32, u32)> {
        let editor = self.editor();
        let _main = self.inst.lock();
        editor.as_ref()?.size()
    }

    /// Identifies the instance, so two handles can be told apart.
    pub fn instance_key(&self) -> usize {
        Arc::as_ptr(&self.inst) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_blobs_round_trip_and_reject_others() {
        let blob = pack(b"abc", b"");
        assert_eq!(unpack(&blob), Some((&b"abc"[..], &b""[..])));
        assert_eq!(unpack(b"PV3S\x05\0\0\0ab"), None);
        assert_eq!(unpack(b"nope"), None);
    }
}
