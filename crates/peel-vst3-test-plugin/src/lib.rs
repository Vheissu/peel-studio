//! VST3 plugins for testing the host, built the way many commercial ones
//! are: the audio processor and the edit controller are separate classes
//! that talk through connection points.
//!
//! - **Peel Test Gain** (effect): one gain parameter (normalised 0..1, a
//!   gain of twice that) and one hidden parameter. It passes audio through
//!   untouched until its controller has connected, so a host that skips the
//!   connection hears no gain. Its state holds the gain; the controller's
//!   own state holds a marker byte.
//! - **Peel Test Sine** (instrument): a sine at the pitch of the last note
//!   held, silent otherwise. MIDI pitch bend is mapped to a hidden
//!   parameter (±2 semitones) and aftertouch to another; it takes tuning
//!   note expression and polyphonic pressure for the note sounding.
//!   Pressure lowers the level: 0.5 × (1 − pressure / 2), the larger of
//!   channel and note pressure. The mod wheel (CC 1) is mapped to a third
//!   hidden parameter that lowers it again: × (1 − wheel / 2).
//!
//! A controller state of the single byte 7, or the host setting the gain to
//! 0.875, makes the controller change the gain itself (to 0.125 or 0.375),
//! as its window would.
//!
//! Peel Test Gain has an editor view that draws nothing. It asks to be
//! 420 × 320 once attached (and 600 × 400 when the host sets the gain to
//! 0.625 while it is open, as a plugin's own resize handle would), resizes within 200 × 150 to 800 × 600, and
//! aborts the process if it is released while attached or its controller
//! is terminated while it is open, so a host that tears down in the wrong
//! order fails its tests.
//!
//! Setting `PEEL_VST3_TEST_CRASH` makes the factory abort, for testing
//! scans in a child process.

#![allow(non_upper_case_globals, non_snake_case)]
// FFI glue: the SDK's enum types differ by platform, so some casts are
// only needed on some, and buffers come in through raw pointers.
#![allow(
    clippy::unnecessary_cast,
    clippy::needless_lifetimes,
    clippy::type_complexity,
    clippy::mut_from_ref,
    clippy::collapsible_match
)]

use std::cell::Cell;
use std::ffi::CStr;
use std::ffi::{CString, c_char, c_void};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::{ptr, slice};

use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComRef, ComWrapper, uid};

fn copy_cstring(src: &str, dst: &mut [c_char]) {
    let c = CString::new(src).unwrap_or_default();
    let bytes = c.as_bytes_with_nul();
    for (s, d) in bytes.iter().zip(dst.iter_mut()) {
        *d = *s as c_char;
    }
    if bytes.len() > dst.len()
        && let Some(last) = dst.last_mut()
    {
        *last = 0;
    }
}

fn copy_wstring(src: &str, dst: &mut [TChar]) {
    let mut len = 0;
    for (s, d) in src.encode_utf16().zip(dst.iter_mut()) {
        *d = s as TChar;
        len += 1;
    }
    if len < dst.len() {
        dst[len] = 0;
    } else if let Some(last) = dst.last_mut() {
        *last = 0;
    }
}

unsafe fn read_f64(stream: *mut IBStream) -> Option<f64> {
    let stream = unsafe { ComRef::from_raw(stream) }?;
    let mut bytes = [0u8; 8];
    let mut got = 0;
    let r = unsafe { stream.read(bytes.as_mut_ptr().cast(), 8, &mut got) };
    (r == kResultOk && got == 8).then(|| f64::from_le_bytes(bytes))
}

unsafe fn write_bytes(stream: *mut IBStream, bytes: &[u8]) -> tresult {
    let Some(stream) = (unsafe { ComRef::from_raw(stream) }) else {
        return kInvalidArgument;
    };
    let mut wrote = 0;
    let r = unsafe {
        stream.write(
            bytes.as_ptr() as *mut c_void,
            bytes.len() as i32,
            &mut wrote,
        )
    };
    if r == kResultOk && wrote == bytes.len() as i32 {
        kResultOk
    } else {
        kResultFalse
    }
}

const GAIN_PROCESSOR: TUID = uid(0x5045454C, 0x56535431, 0x47414950, 0x524F4331);
const GAIN_CONTROLLER: TUID = uid(0x5045454C, 0x56535431, 0x4741494E, 0x43544C31);
const SINE_PROCESSOR: TUID = uid(0x5045454C, 0x56535431, 0x53494E45, 0x50524F31);
const SINE_CONTROLLER: TUID = uid(0x5045454C, 0x56535431, 0x53494E45, 0x43544C31);

const GAIN: ParamID = 0;
const HIDDEN: ParamID = 1;
/// The sine's hidden parameters MIDI pitch bend and aftertouch map to.
const BEND: ParamID = 2;
const PRESSURE: ParamID = 3;
const WHEEL: ParamID = 4;

/// Bus layout and the plumbing both processors share.
struct Buses {
    instrument: bool,
}

impl Buses {
    unsafe fn count(&self, media: MediaType, dir: BusDirection) -> i32 {
        match (media as MediaTypes, dir as BusDirections) {
            (MediaTypes_::kAudio, BusDirections_::kOutput) => 1,
            (MediaTypes_::kAudio, BusDirections_::kInput) => i32::from(!self.instrument),
            (MediaTypes_::kEvent, BusDirections_::kInput) => i32::from(self.instrument),
            _ => 0,
        }
    }

    unsafe fn info(
        &self,
        media: MediaType,
        dir: BusDirection,
        index: i32,
        bus: *mut BusInfo,
    ) -> tresult {
        if index != 0 || index >= unsafe { self.count(media, dir) } {
            return kInvalidArgument;
        }
        let bus = unsafe { &mut *bus };
        bus.mediaType = media;
        bus.direction = dir;
        bus.channelCount = if media as MediaTypes == MediaTypes_::kAudio {
            2
        } else {
            16
        };
        copy_wstring(
            if dir as BusDirections == BusDirections_::kInput {
                "In"
            } else {
                "Out"
            },
            &mut bus.name,
        );
        bus.busType = BusTypes_::kMain as BusType;
        bus.flags = BusInfo_::BusFlags_::kDefaultActive as u32;
        kResultOk
    }
}

struct GainProcessor {
    gain: AtomicU64,
    connected: AtomicBool,
}

impl Class for GainProcessor {
    type Interfaces = (IComponent, IAudioProcessor, IConnectionPoint);
}

impl IPluginBaseTrait for GainProcessor {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IConnectionPointTrait for GainProcessor {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        self.connected.store(!other.is_null(), Ordering::Relaxed);
        kResultOk
    }
    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        self.connected.store(false, Ordering::Relaxed);
        kResultOk
    }
    unsafe fn notify(&self, _message: *mut IMessage) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for GainProcessor {
    unsafe fn getControllerClassId(&self, class_id: *mut TUID) -> tresult {
        unsafe { *class_id = GAIN_CONTROLLER };
        kResultOk
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, dir: BusDirection) -> i32 {
        unsafe { Buses { instrument: false }.count(media, dir) }
    }
    unsafe fn getBusInfo(
        &self,
        media: MediaType,
        dir: BusDirection,
        index: i32,
        bus: *mut BusInfo,
    ) -> tresult {
        unsafe { Buses { instrument: false }.info(media, dir, index, bus) }
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, _m: MediaType, _d: BusDirection, _i: i32, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        match unsafe { read_f64(state) } {
            Some(g) => {
                self.gain.store(g.to_bits(), Ordering::Relaxed);
                kResultOk
            }
            None => kResultFalse,
        }
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        let g = f64::from_bits(self.gain.load(Ordering::Relaxed));
        unsafe { write_bytes(state, &g.to_le_bytes()) }
    }
}

unsafe fn stereo_only(
    inputs: *mut SpeakerArrangement,
    ni: i32,
    outputs: *mut SpeakerArrangement,
    no: i32,
    want_in: i32,
) -> tresult {
    if ni != want_in || no != 1 {
        return kResultFalse;
    }
    let ins = unsafe { slice::from_raw_parts(inputs, ni as usize) };
    if ins.iter().any(|a| *a != SpeakerArr::kStereo) || unsafe { *outputs } != SpeakerArr::kStereo {
        return kResultFalse;
    }
    kResultTrue
}

/// The stereo output channels of `data`, and its inputs when it has some.
unsafe fn channels<'a>(
    data: &'a ProcessData,
) -> Option<(Option<[&'a [f32]; 2]>, [&'a mut [f32]; 2])> {
    let n = data.numSamples as usize;
    if data.numOutputs < 1 {
        return None;
    }
    let out = unsafe { &*data.outputs };
    if out.numChannels != 2 {
        return None;
    }
    let oc = unsafe { slice::from_raw_parts(out.__field0.channelBuffers32, 2) };
    let outs = unsafe {
        [
            slice::from_raw_parts_mut(oc[0], n),
            slice::from_raw_parts_mut(oc[1], n),
        ]
    };
    let ins = (data.numInputs >= 1)
        .then(|| unsafe { &*data.inputs })
        .filter(|b| b.numChannels == 2)
        .map(|b| {
            let ic = unsafe { slice::from_raw_parts(b.__field0.channelBuffers32, 2) };
            unsafe {
                [
                    slice::from_raw_parts(ic[0] as *const f32, n),
                    slice::from_raw_parts(ic[1] as *const f32, n),
                ]
            }
        });
    Some((ins, outs))
}

impl IAudioProcessorTrait for GainProcessor {
    unsafe fn setBusArrangements(
        &self,
        i: *mut SpeakerArrangement,
        ni: i32,
        o: *mut SpeakerArrangement,
        no: i32,
    ) -> tresult {
        unsafe { stereo_only(i, ni, o, no, 1) }
    }
    unsafe fn getBusArrangement(
        &self,
        _dir: BusDirection,
        index: i32,
        arr: *mut SpeakerArrangement,
    ) -> tresult {
        if index != 0 {
            return kInvalidArgument;
        }
        unsafe { *arr = SpeakerArr::kStereo };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 {
            kResultOk
        } else {
            kNotImplemented
        }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        0
    }
    unsafe fn setupProcessing(&self, _setup: *mut ProcessSetup) -> tresult {
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let data = unsafe { &*data };
        if let Some(changes) = unsafe { ComRef::from_raw(data.inputParameterChanges) } {
            for i in 0..unsafe { changes.getParameterCount() } {
                let Some(q) = (unsafe { ComRef::from_raw(changes.getParameterData(i)) }) else {
                    continue;
                };
                let (mut offset, mut value) = (0, 0.0);
                let last = unsafe { q.getPointCount() } - 1;
                if unsafe { q.getParameterId() } == GAIN
                    && unsafe { q.getPoint(last, &mut offset, &mut value) } == kResultOk
                {
                    self.gain.store(value.to_bits(), Ordering::Relaxed);
                }
            }
        }
        let Some((Some(ins), outs)) = (unsafe { channels(data) }) else {
            return kResultOk;
        };
        let gain = if self.connected.load(Ordering::Relaxed) {
            2.0 * f64::from_bits(self.gain.load(Ordering::Relaxed)) as f32
        } else {
            1.0
        };
        for (inp, out) in ins.iter().zip(outs) {
            for (o, i) in out.iter_mut().zip(inp.iter()) {
                *o = i * gain;
            }
        }
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

struct SineProcessor {
    /// The pitch and note id sounding.
    note: Cell<Option<(i16, i32)>>,
    phase: Cell<f64>,
    rate: Cell<f64>,
    /// Normalised bend (0.5 is none) and channel pressure.
    bend: Cell<f64>,
    pressure: Cell<f64>,
    /// The sounding note's tuning in semitones and pressure.
    tuning: Cell<f64>,
    poly: Cell<f64>,
    wheel: Cell<f64>,
}

impl Class for SineProcessor {
    type Interfaces = (IComponent, IAudioProcessor);
}

impl IPluginBaseTrait for SineProcessor {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        kResultOk
    }
}

impl IComponentTrait for SineProcessor {
    unsafe fn getControllerClassId(&self, class_id: *mut TUID) -> tresult {
        unsafe { *class_id = SINE_CONTROLLER };
        kResultOk
    }
    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }
    unsafe fn getBusCount(&self, media: MediaType, dir: BusDirection) -> i32 {
        unsafe { Buses { instrument: true }.count(media, dir) }
    }
    unsafe fn getBusInfo(
        &self,
        media: MediaType,
        dir: BusDirection,
        index: i32,
        bus: *mut BusInfo,
    ) -> tresult {
        unsafe { Buses { instrument: true }.info(media, dir, index, bus) }
    }
    unsafe fn getRoutingInfo(&self, _i: *mut RoutingInfo, _o: *mut RoutingInfo) -> tresult {
        kNotImplemented
    }
    unsafe fn activateBus(&self, _m: MediaType, _d: BusDirection, _i: i32, _s: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setActive(&self, _state: TBool) -> tresult {
        self.note.set(None);
        kResultOk
    }
    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }
}

impl IAudioProcessorTrait for SineProcessor {
    unsafe fn setBusArrangements(
        &self,
        i: *mut SpeakerArrangement,
        ni: i32,
        o: *mut SpeakerArrangement,
        no: i32,
    ) -> tresult {
        unsafe { stereo_only(i, ni, o, no, 0) }
    }
    unsafe fn getBusArrangement(
        &self,
        dir: BusDirection,
        index: i32,
        arr: *mut SpeakerArrangement,
    ) -> tresult {
        if index != 0 || dir as BusDirections != BusDirections_::kOutput {
            return kInvalidArgument;
        }
        unsafe { *arr = SpeakerArr::kStereo };
        kResultOk
    }
    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == SymbolicSampleSizes_::kSample32 as i32 {
            kResultOk
        } else {
            kNotImplemented
        }
    }
    unsafe fn getLatencySamples(&self) -> u32 {
        0
    }
    unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
        self.rate.set(unsafe { (*setup).sampleRate });
        kResultOk
    }
    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let data = unsafe { &*data };
        let Some((_, [l, r])) = (unsafe { channels(data) }) else {
            return kResultOk;
        };
        if let Some(changes) = unsafe { ComRef::from_raw(data.inputParameterChanges) } {
            for i in 0..unsafe { changes.getParameterCount() } {
                let Some(q) = (unsafe { ComRef::from_raw(changes.getParameterData(i)) }) else {
                    continue;
                };
                let (mut offset, mut value) = (0, 0.0);
                let last = unsafe { q.getPointCount() } - 1;
                if unsafe { q.getPoint(last, &mut offset, &mut value) } != kResultOk {
                    continue;
                }
                match unsafe { q.getParameterId() } {
                    BEND => self.bend.set(value),
                    PRESSURE => self.pressure.set(value),
                    WHEEL => self.wheel.set(value),
                    _ => {}
                }
            }
        }
        let events = unsafe { ComRef::from_raw(data.inputEvents) };
        let count = events.as_ref().map_or(0, |e| unsafe { e.getEventCount() });
        let mine = |id: i32, pitch: i16| match self.note.get() {
            Some((p, n)) => (id >= 0 && id == n) || (id < 0 && pitch == p),
            None => false,
        };
        let mut next = 0;
        let mut event = unsafe { std::mem::zeroed::<Event>() };
        for i in 0..l.len() {
            while next < count {
                let e = events.as_ref().unwrap();
                if unsafe { e.getEvent(next, &mut event) } != kResultOk
                    || event.sampleOffset as usize > i
                {
                    break;
                }
                match u32::from(event.r#type) {
                    t if t == Event_::EventTypes_::kNoteOnEvent as u32 => {
                        let on = unsafe { event.__field0.noteOn };
                        self.note.set(Some((on.pitch, on.noteId)));
                        self.tuning.set(0.0);
                        self.poly.set(0.0);
                    }
                    t if t == Event_::EventTypes_::kNoteOffEvent as u32 => {
                        let off = unsafe { event.__field0.noteOff };
                        if mine(off.noteId, off.pitch) {
                            self.note.set(None);
                        }
                    }
                    t if t == Event_::EventTypes_::kPolyPressureEvent as u32 => {
                        let p = unsafe { event.__field0.polyPressure };
                        if mine(p.noteId, p.pitch) {
                            self.poly.set(f64::from(p.pressure));
                        }
                    }
                    t if t == Event_::EventTypes_::kNoteExpressionValueEvent as u32 => {
                        let x = unsafe { event.__field0.noteExpressionValue };
                        if x.typeId == NoteExpressionTypeIDs_::kTuningTypeID as NoteExpressionTypeID
                            && self.note.get().is_some_and(|(_, n)| n == x.noteId)
                        {
                            self.tuning.set(240.0 * (x.value - 0.5));
                        }
                    }
                    _ => {}
                }
                next += 1;
            }
            let v = match self.note.get() {
                Some((p, _)) => {
                    let semis =
                        f64::from(p) + 2.0 * (2.0 * self.bend.get() - 1.0) + self.tuning.get();
                    let hz = 440.0 * 2f64.powf((semis - 69.0) / 12.0);
                    let ph = self.phase.get() + hz / self.rate.get().max(1.0);
                    self.phase.set(ph.fract());
                    let pressure = self.pressure.get().max(self.poly.get());
                    let wheel = 1.0 - 0.5 * self.wheel.get() as f32;
                    (ph * std::f64::consts::TAU).sin() as f32
                        * 0.5
                        * (1.0 - 0.5 * pressure as f32)
                        * wheel
                }
                None => 0.0,
            };
            l[i] = v;
            r[i] = v;
        }
        kResultOk
    }
    unsafe fn getTailSamples(&self) -> u32 {
        0
    }
}

struct Controller {
    gain: Cell<f64>,
    hidden: Cell<f64>,
    marker: Cell<u8>,
    connected: Cell<bool>,
    handler: Cell<Option<ComPtr<IComponentHandler>>>,
    params: bool,
    /// Editor views attached now.
    views: Rc<Cell<u32>>,
    /// The attached editor and its frame.
    open: Rc<Cell<Option<(ComPtr<IPlugFrame>, *mut IPlugView)>>>,
}

/// Asks the host, through the open editor's frame, to make it `w` × `h`.
fn ask_resize(frame: &ComPtr<IPlugFrame>, view: *mut IPlugView, w: i32, h: i32) {
    let mut r = ViewRect {
        left: 0,
        top: 0,
        right: w,
        bottom: h,
    };
    unsafe { frame.resizeView(view, &mut r) };
}

/// The editor: no drawing, just the size and teardown rules.
struct TestView {
    frame: Cell<Option<ComPtr<IPlugFrame>>>,
    size: Cell<(i32, i32)>,
    attached: Cell<bool>,
    views: Rc<Cell<u32>>,
    open: Rc<Cell<Option<(ComPtr<IPlugFrame>, *mut IPlugView)>>>,
    /// Itself as the host sees it, for `resizeView`.
    this: Cell<*mut IPlugView>,
}

impl Class for TestView {
    type Interfaces = (IPlugView,);
}

impl Drop for TestView {
    fn drop(&mut self) {
        if self.attached.get() {
            eprintln!("Peel Test Gain: the editor was released while attached");
            std::process::abort();
        }
    }
}

fn platform_view(kind: FIDString) -> bool {
    if kind.is_null() {
        return false;
    }
    let kind = unsafe { CStr::from_ptr(kind) };
    (cfg!(target_os = "macos") && kind == c"NSView") || (cfg!(windows) && kind == c"HWND")
}

impl IPlugViewTrait for TestView {
    unsafe fn isPlatformTypeSupported(&self, kind: FIDString) -> tresult {
        if platform_view(kind) {
            kResultTrue
        } else {
            kResultFalse
        }
    }
    unsafe fn attached(&self, parent: *mut c_void, kind: FIDString) -> tresult {
        if parent.is_null() || !platform_view(kind) || self.attached.get() {
            return kInvalidArgument;
        }
        self.attached.set(true);
        self.views.set(self.views.get() + 1);
        // Size itself once it has a window, as many editors do.
        let frame = self.frame.take();
        if let Some(f) = &frame {
            ask_resize(f, self.this.get(), 420, 320);
            self.open.set(Some((f.clone(), self.this.get())));
        }
        self.frame.set(frame);
        kResultOk
    }
    unsafe fn removed(&self) -> tresult {
        if !self.attached.replace(false) {
            return kResultFalse;
        }
        self.views.set(self.views.get() - 1);
        self.open.set(None);
        kResultOk
    }
    unsafe fn onWheel(&self, _distance: f32) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyDown(&self, _key: char16, _code: int16, _modifiers: int16) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyUp(&self, _key: char16, _code: int16, _modifiers: int16) -> tresult {
        kResultFalse
    }
    unsafe fn getSize(&self, size: *mut ViewRect) -> tresult {
        let Some(size) = (unsafe { size.as_mut() }) else {
            return kInvalidArgument;
        };
        let (w, h) = self.size.get();
        *size = ViewRect {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        kResultOk
    }
    unsafe fn onSize(&self, size: *mut ViewRect) -> tresult {
        let Some(r) = (unsafe { size.as_ref() }) else {
            return kInvalidArgument;
        };
        self.size.set((r.right - r.left, r.bottom - r.top));
        kResultOk
    }
    unsafe fn onFocus(&self, _state: TBool) -> tresult {
        kResultOk
    }
    unsafe fn setFrame(&self, frame: *mut IPlugFrame) -> tresult {
        self.frame
            .set(unsafe { ComRef::from_raw(frame) }.map(|f| f.to_com_ptr()));
        kResultOk
    }
    unsafe fn canResize(&self) -> tresult {
        kResultTrue
    }
    unsafe fn checkSizeConstraint(&self, rect: *mut ViewRect) -> tresult {
        let Some(r) = (unsafe { rect.as_mut() }) else {
            return kInvalidArgument;
        };
        let w = (r.right - r.left).clamp(200, 800);
        let h = (r.bottom - r.top).clamp(150, 600);
        r.right = r.left + w;
        r.bottom = r.top + h;
        kResultOk
    }
}

impl Controller {
    /// Changes the gain as the plugin's own window would, telling the host.
    unsafe fn edit(&self, value: f64) {
        self.gain.set(value);
        let handler = self.handler.take();
        if let Some(h) = &handler {
            unsafe {
                h.beginEdit(GAIN);
                h.performEdit(GAIN, value);
                h.endEdit(GAIN);
            }
        }
        self.handler.set(handler);
    }
}

impl Class for Controller {
    type Interfaces = (
        IEditController,
        IConnectionPoint,
        IMidiMapping,
        INoteExpressionController,
    );
}

/// The sine maps pitch bend and aftertouch; the gain maps nothing.
impl IMidiMappingTrait for Controller {
    unsafe fn getMidiControllerAssignment(
        &self,
        bus: i32,
        channel: i16,
        number: CtrlNumber,
        id: *mut ParamID,
    ) -> tresult {
        if self.params || bus != 0 || channel != 0 || id.is_null() {
            return kResultFalse;
        }
        let param = match number as u32 {
            n if n == ControllerNumbers_::kPitchBend as u32 => BEND,
            n if n == ControllerNumbers_::kAfterTouch as u32 => PRESSURE,
            1 => WHEEL,
            _ => return kResultFalse,
        };
        unsafe { *id = param };
        kResultTrue
    }
}

/// The sine takes tuning; the gain takes no note expression.
impl INoteExpressionControllerTrait for Controller {
    unsafe fn getNoteExpressionCount(&self, bus: i32, channel: i16) -> i32 {
        if self.params || bus != 0 || channel != 0 {
            0
        } else {
            1
        }
    }
    unsafe fn getNoteExpressionInfo(
        &self,
        bus: i32,
        channel: i16,
        index: i32,
        info: *mut NoteExpressionTypeInfo,
    ) -> tresult {
        if self.params || bus != 0 || channel != 0 || index != 0 || info.is_null() {
            return kInvalidArgument;
        }
        let info = unsafe { &mut *info };
        info.typeId = NoteExpressionTypeIDs_::kTuningTypeID as NoteExpressionTypeID;
        copy_wstring("Tuning", &mut info.title);
        copy_wstring("Tune", &mut info.shortTitle);
        copy_wstring("st", &mut info.units);
        info.valueDesc = NoteExpressionValueDescription {
            defaultValue: 0.5,
            minimum: 0.0,
            maximum: 1.0,
            stepCount: 0,
        };
        info.associatedParameterId = u32::MAX;
        info.flags = 0;
        kResultOk
    }
    unsafe fn getNoteExpressionStringByValue(
        &self,
        _bus: i32,
        _channel: i16,
        _id: NoteExpressionTypeID,
        _value: NoteExpressionValue,
        _string: *mut String128,
    ) -> tresult {
        kNotImplemented
    }
    unsafe fn getNoteExpressionValueByString(
        &self,
        _bus: i32,
        _channel: i16,
        _id: NoteExpressionTypeID,
        _string: *const TChar,
        _value: *mut NoteExpressionValue,
    ) -> tresult {
        kNotImplemented
    }
}

impl IPluginBaseTrait for Controller {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
    unsafe fn terminate(&self) -> tresult {
        if self.views.get() > 0 {
            eprintln!("Peel Test Gain: the controller was terminated with its editor open");
            std::process::abort();
        }
        self.handler.set(None);
        kResultOk
    }
}

impl IConnectionPointTrait for Controller {
    unsafe fn connect(&self, other: *mut IConnectionPoint) -> tresult {
        self.connected.set(!other.is_null());
        kResultOk
    }
    unsafe fn disconnect(&self, _other: *mut IConnectionPoint) -> tresult {
        self.connected.set(false);
        kResultOk
    }
    unsafe fn notify(&self, _message: *mut IMessage) -> tresult {
        kResultOk
    }
}

impl IEditControllerTrait for Controller {
    unsafe fn setComponentState(&self, state: *mut IBStream) -> tresult {
        if !self.params {
            return kResultOk;
        }
        match unsafe { read_f64(state) } {
            Some(g) => {
                self.gain.set(g);
                kResultOk
            }
            None => kResultFalse,
        }
    }
    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        let Some(stream) = (unsafe { ComRef::from_raw(state) }) else {
            return kInvalidArgument;
        };
        let mut b = [0u8; 1];
        let mut got = 0;
        if unsafe { stream.read(b.as_mut_ptr().cast(), 1, &mut got) } == kResultOk && got == 1 {
            self.marker.set(b[0]);
        }
        // Marker 7 acts like a knob turned in the plugin's own window.
        if b[0] == 7 {
            unsafe { self.edit(0.125) };
        }
        kResultOk
    }
    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        unsafe { write_bytes(state, &[self.marker.get()]) }
    }
    unsafe fn getParameterCount(&self) -> i32 {
        if self.params { 2 } else { 0 }
    }
    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        let info = unsafe { &mut *info };
        let flags = ParameterInfo_::ParameterFlags_::kCanAutomate as i32;
        match (self.params, index) {
            (true, 0) => {
                info.id = GAIN;
                copy_wstring("Gain", &mut info.title);
                copy_wstring("Gain", &mut info.shortTitle);
                copy_wstring("x", &mut info.units);
                info.defaultNormalizedValue = 0.5;
                info.flags = flags;
            }
            (true, 1) => {
                info.id = HIDDEN;
                copy_wstring("Hidden", &mut info.title);
                copy_wstring("Hidden", &mut info.shortTitle);
                copy_wstring("", &mut info.units);
                info.defaultNormalizedValue = 0.0;
                info.flags = ParameterInfo_::ParameterFlags_::kIsHidden as i32;
            }
            _ => return kInvalidArgument,
        }
        info.stepCount = 0;
        info.unitId = 0;
        kResultOk
    }
    unsafe fn getParamStringByValue(&self, id: u32, value: f64, string: *mut String128) -> tresult {
        if id != GAIN {
            return kInvalidArgument;
        }
        copy_wstring(&format!("{:.2}x", value * 2.0), unsafe { &mut *string });
        kResultOk
    }
    unsafe fn getParamValueByString(&self, _id: u32, _s: *mut TChar, _v: *mut f64) -> tresult {
        kNotImplemented
    }
    unsafe fn normalizedParamToPlain(&self, _id: u32, value: f64) -> f64 {
        value
    }
    unsafe fn plainParamToNormalized(&self, _id: u32, value: f64) -> f64 {
        value
    }
    unsafe fn getParamNormalized(&self, id: u32) -> f64 {
        match id {
            GAIN => self.gain.get(),
            HIDDEN => self.hidden.get(),
            _ => 0.0,
        }
    }
    unsafe fn setParamNormalized(&self, id: u32, value: f64) -> tresult {
        // 0.875 acts like the knob being turned to 0.375 in the plugin's
        // own window.
        if id == GAIN && value == 0.875 {
            unsafe { self.edit(0.375) };
            return kResultOk;
        }
        if id == GAIN && value == 0.625 {
            let open = self.open.take();
            if let Some((frame, view)) = &open {
                ask_resize(frame, *view, 600, 400);
            }
            self.open.set(open);
        }
        match id {
            GAIN => self.gain.set(value),
            HIDDEN => self.hidden.set(value),
            _ => return kInvalidArgument,
        }
        kResultOk
    }
    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        self.handler
            .set(unsafe { ComRef::from_raw(handler) }.map(|h| h.to_com_ptr()));
        kResultOk
    }
    unsafe fn createView(&self, name: *const c_char) -> *mut IPlugView {
        let editor = !name.is_null() && unsafe { CStr::from_ptr(name) } == c"editor";
        if !self.params || !editor {
            return ptr::null_mut();
        }
        let view = ComWrapper::new(TestView {
            frame: Cell::new(None),
            size: Cell::new((300, 200)),
            attached: Cell::new(false),
            views: self.views.clone(),
            open: self.open.clone(),
            this: Cell::new(ptr::null_mut()),
        });
        let ptr = view.to_com_ptr::<IPlugView>().expect("a view");
        view.this.set(ptr.as_ptr());
        ptr.into_raw()
    }
}

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory2,);
}

const CLASSES: [(TUID, &str, &str, &str); 4] = [
    (
        GAIN_PROCESSOR,
        "Audio Module Class",
        "Peel Test Gain",
        "Fx|Dynamics",
    ),
    (
        GAIN_CONTROLLER,
        "Component Controller Class",
        "Peel Test Gain",
        "",
    ),
    (
        SINE_PROCESSOR,
        "Audio Module Class",
        "Peel Test Sine",
        "Instrument|Synth",
    ),
    (
        SINE_CONTROLLER,
        "Component Controller Class",
        "Peel Test Sine",
        "",
    ),
];

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        let info = unsafe { &mut *info };
        copy_cstring("Peel Test", &mut info.vendor);
        copy_cstring("", &mut info.url);
        copy_cstring("", &mut info.email);
        info.flags = PFactoryInfo_::FactoryFlags_::kUnicode as int32;
        kResultOk
    }
    unsafe fn countClasses(&self) -> i32 {
        CLASSES.len() as i32
    }
    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        let Some((cid, category, name, _)) = CLASSES.get(index as usize) else {
            return kInvalidArgument;
        };
        let info = unsafe { &mut *info };
        info.cid = *cid;
        info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as int32;
        copy_cstring(category, &mut info.category);
        copy_cstring(name, &mut info.name);
        kResultOk
    }
    unsafe fn createInstance(
        &self,
        cid: FIDString,
        iid: FIDString,
        obj: *mut *mut c_void,
    ) -> tresult {
        let cid = unsafe { *(cid as *const TUID) };
        let controller = |params| Controller {
            gain: Cell::new(0.5),
            hidden: Cell::new(0.0),
            marker: Cell::new(0),
            connected: Cell::new(false),
            handler: Cell::new(None),
            params,
            views: Rc::new(Cell::new(0)),
            open: Rc::new(Cell::new(None)),
        };
        let instance = match cid {
            GAIN_PROCESSOR => ComWrapper::new(GainProcessor {
                gain: AtomicU64::new(0.5f64.to_bits()),
                connected: AtomicBool::new(false),
            })
            .to_com_ptr::<FUnknown>(),
            SINE_PROCESSOR => ComWrapper::new(SineProcessor {
                note: Cell::new(None),
                phase: Cell::new(0.0),
                rate: Cell::new(48_000.0),
                bend: Cell::new(0.5),
                pressure: Cell::new(0.0),
                tuning: Cell::new(0.0),
                poly: Cell::new(0.0),
                wheel: Cell::new(0.0),
            })
            .to_com_ptr::<FUnknown>(),
            GAIN_CONTROLLER => ComWrapper::new(controller(true)).to_com_ptr::<FUnknown>(),
            SINE_CONTROLLER => ComWrapper::new(controller(false)).to_com_ptr::<FUnknown>(),
            _ => None,
        };
        let Some(instance) = instance else {
            return kInvalidArgument;
        };
        let ptr = instance.as_ptr();
        unsafe { ((*(*ptr).vtbl).queryInterface)(ptr, iid as *const TUID, obj) }
    }
}

impl IPluginFactory2Trait for Factory {
    unsafe fn getClassInfo2(&self, index: i32, info: *mut PClassInfo2) -> tresult {
        let Some((cid, category, name, sub)) = CLASSES.get(index as usize) else {
            return kInvalidArgument;
        };
        let info = unsafe { &mut *info };
        info.cid = *cid;
        info.cardinality = PClassInfo_::ClassCardinality_::kManyInstances as int32;
        copy_cstring(category, &mut info.category);
        copy_cstring(name, &mut info.name);
        info.classFlags = 0;
        copy_cstring(sub, &mut info.subCategories);
        copy_cstring("Peel Test", &mut info.vendor);
        copy_cstring("1.0.0", &mut info.version);
        copy_cstring("VST 3.7", &mut info.sdkVersion);
        kResultOk
    }
}

#[cfg(target_os = "windows")]
#[unsafe(no_mangle)]
extern "system" fn InitDll() -> bool {
    true
}

#[cfg(target_os = "windows")]
#[unsafe(no_mangle)]
extern "system" fn ExitDll() -> bool {
    true
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "system" fn bundleEntry(_bundle: *mut c_void) -> bool {
    true
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "system" fn bundleExit() -> bool {
    true
}

#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
extern "system" fn ModuleEntry(_library: *mut c_void) -> bool {
    true
}

#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
extern "system" fn ModuleExit() -> bool {
    true
}

#[unsafe(no_mangle)]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    if std::env::var_os("PEEL_VST3_TEST_CRASH").is_some() {
        std::process::abort();
    }
    ComWrapper::new(Factory)
        .to_com_ptr::<IPluginFactory>()
        .map_or(ptr::null_mut(), ComPtr::into_raw)
}
