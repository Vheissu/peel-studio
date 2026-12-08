//! An Audio Unit as a [`Device`].

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use objc2_audio_toolbox::{AudioUnitRender, AudioUnitRenderActionFlags, MusicDeviceMIDIEvent};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp, AudioTimeStampFlags};
use peel_dsp::{
    Device, DeviceDescriptor, DeviceEvent, DeviceKind, EventKind, ParamId, ProcessContext,
};

use super::descriptor::{DescriptorSpec, intern};
use super::editor::Editor;
use super::unit::{ParamInfo, Unit};
use crate::AuError;
use crate::info::{AuEditorSize, AuIdle, AuPluginInfo, TYPE_MUSIC_EFFECT};

/// What the device and its handle share.
struct Shared {
    /// Declared first so it closes before the unit goes.
    editor: Mutex<Option<Editor>>,
    /// Parameter values at the last idle, to notice changes the unit made.
    seen: Mutex<Vec<f32>>,
    /// The last value the host set for each descriptor parameter (bits of
    /// an `f32`, NaN for none), so automation is not taken for an edit
    /// made in the unit's editor.
    host_sent: Vec<AtomicU32>,
    unit: Unit,
    info: AuPluginInfo,
    descriptor: &'static DeviceDescriptor,
    params: Vec<ParamInfo>,
    /// Latency in frames and tail in seconds (bits of an `f32`, or
    /// `u32::MAX` for unknown), read on the main thread at each prepare.
    latency: AtomicU32,
    tail: AtomicU32,
    render_errors: AtomicU64,
}

/// The effect input, read by the unit from inside `AudioUnitRender`.
struct Input {
    left: Vec<f32>,
    right: Vec<f32>,
    frames: usize,
}

/// A stereo buffer list: `AudioBufferList` with room for two buffers.
#[repr(C)]
struct StereoList {
    count: u32,
    buffers: [AudioBuffer; 2],
}

/// An Audio Unit instance processing as a Peel device.
pub struct AuDevice {
    shared: Arc<Shared>,
    kind: DeviceKind,
    takes_notes: bool,
    /// Owned through `Box::into_raw`; freed in `Drop` after the unit lets
    /// go of it.
    input: *mut Input,
    sample_rate: f32,
    max_block: usize,
    sample_time: f64,
    /// Voices sounding on each key, so overlapping notes on one key end
    /// with the last of them.
    held: [u8; 128],
    bend_range: f32,
}

// SAFETY: `input` is only touched by the thread that owns the device and,
// during `AudioUnitRender` on that same thread, by the unit.
unsafe impl Send for AuDevice {}

/// The unit asks for its input. `refcon` is the device's `Input`.
unsafe extern "C-unwind" fn provide_input(
    refcon: NonNull<c_void>,
    _flags: NonNull<AudioUnitRenderActionFlags>,
    _time: NonNull<AudioTimeStamp>,
    _bus: u32,
    frames: u32,
    data: *mut AudioBufferList,
) -> i32 {
    // SAFETY: the refcon is the live `Input` set at load; the unit calls
    // this only from inside our own render.
    let input = unsafe { refcon.cast::<Input>().as_ref() };
    let Some(list) = NonNull::new(data.cast::<StereoList>()) else {
        return -50;
    };
    // SAFETY: the unit passes a list with `count` buffers; we asked for two.
    let list = unsafe { &mut *list.as_ptr() };
    let frames = frames as usize;
    for i in 0..(list.count as usize).min(2) {
        let src = if i == 0 { &input.left } else { &input.right };
        let buf = &mut list.buffers[i];
        let n = frames.min(input.frames).min(src.len());
        if buf.mData.is_null() {
            buf.mData = src.as_ptr() as *mut c_void;
            buf.mDataByteSize = (n * 4) as u32;
            continue;
        }
        let room = buf.mDataByteSize as usize / 4;
        // SAFETY: the unit's buffer holds `mDataByteSize` bytes.
        let dst = unsafe { std::slice::from_raw_parts_mut(buf.mData.cast::<f32>(), room) };
        let n = n.min(room);
        dst[..n].copy_from_slice(&src[..n]);
        dst[n..].fill(0.0);
    }
    0
}

impl AuDevice {
    /// Creates and initializes `info`'s unit for stereo at `sample_rate`.
    /// Main thread.
    pub fn load(
        info: &AuPluginInfo,
        sample_rate: f32,
        max_block: usize,
    ) -> Result<AuDevice, AuError> {
        let component =
            super::find(info.codes).ok_or_else(|| AuError::NotFound(info.id.clone()))?;
        let unit = Unit::new(component)?;
        let kind = if info.is_instrument() {
            DeviceKind::Instrument
        } else {
            DeviceKind::Effect
        };
        let input = Box::into_raw(Box::new(Input {
            left: vec![0.0; max_block.max(1)],
            right: vec![0.0; max_block.max(1)],
            frames: 0,
        }));
        let configured = (|| {
            unit.set_format(f64::from(sample_rate), kind == DeviceKind::Effect)?;
            unit.set_max_frames(max_block.max(1) as u32)?;
            if kind == DeviceKind::Effect {
                unit.set_input_callback(Some(provide_input), input.cast())?;
            }
            unit.initialize()
        })();
        if let Err(e) = configured {
            drop(unit);
            // SAFETY: the unit that might have used it is gone.
            drop(unsafe { Box::from_raw(input) });
            return Err(e);
        }
        let params = unit.params();
        let descriptor = intern(DescriptorSpec::new(
            format!("au:{}", info.id),
            info.name.clone(),
            if info.vendor.is_empty() {
                "Audio Unit".to_string()
            } else {
                format!("Audio Unit by {}", info.vendor)
            },
            kind,
            &params,
        ));
        let shared = Arc::new(Shared {
            editor: Mutex::new(None),
            seen: Mutex::new(Vec::new()),
            host_sent: descriptor
                .params
                .iter()
                .map(|_| AtomicU32::new(f32::NAN.to_bits()))
                .collect(),
            unit,
            info: info.clone(),
            descriptor,
            params,
            latency: AtomicU32::new(0),
            tail: AtomicU32::new(u32::MAX),
            render_errors: AtomicU64::new(0),
        });
        let device = AuDevice {
            shared,
            kind,
            takes_notes: kind == DeviceKind::Instrument || info.codes.kind == TYPE_MUSIC_EFFECT,
            input,
            sample_rate,
            max_block: max_block.max(1),
            sample_time: 0.0,
            held: [0; 128],
            bend_range: 2.0,
        };
        device.read_timing();
        Ok(device)
    }

    pub fn handle(&self) -> AuHandle {
        AuHandle {
            shared: Arc::clone(&self.shared),
        }
    }

    pub fn info(&self) -> &AuPluginInfo {
        &self.shared.info
    }

    /// Tells the unit whether it renders faster than real time. Main
    /// thread; the unit is briefly uninitialized.
    pub fn set_offline_render(&mut self, offline: bool) -> bool {
        let unit = &self.shared.unit;
        unit.uninitialize();
        let ok = unit.set_offline(offline);
        if unit.initialize().is_err() {
            self.shared.render_errors.fetch_add(1, Ordering::Relaxed);
        }
        ok
    }

    pub fn load_state(&self, data: &[u8]) -> Result<(), AuError> {
        self.shared.unit.load_state(data)
    }

    /// Render calls the unit refused since loading.
    pub fn render_errors(&self) -> u64 {
        self.shared.render_errors.load(Ordering::Relaxed)
    }

    fn read_timing(&self) {
        let unit = &self.shared.unit;
        let frames = (unit.latency_seconds() * f64::from(self.sample_rate)).round();
        self.shared
            .latency
            .store(frames.clamp(0.0, 1e7) as u32, Ordering::Relaxed);
        let tail = unit
            .tail_seconds()
            .map_or(u32::MAX, |t| (t as f32).to_bits());
        self.shared.tail.store(tail, Ordering::Relaxed);
    }

    fn midi(&self, status: u8, data1: u8, data2: u8, offset: u32) {
        // SAFETY: the unit is live; a unit that takes no MIDI just refuses.
        unsafe {
            MusicDeviceMIDIEvent(
                self.shared.unit.raw(),
                u32::from(status),
                u32::from(data1 & 0x7f),
                u32::from(data2 & 0x7f),
                offset,
            )
        };
    }

    fn send(&mut self, kind: &EventKind, offset: u32) {
        if let EventKind::Param { id, value } = *kind {
            self.set_param_at(id, value, offset);
            return;
        }
        if !self.takes_notes {
            return;
        }
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 127.0).round() as u8;
        match *kind {
            EventKind::NoteOn { key, velocity, .. } if key < 128 => {
                self.held[key as usize] = self.held[key as usize].saturating_add(1);
                self.midi(0x90, key, byte(velocity).max(1), offset);
            }
            EventKind::NoteOff { key, velocity, .. } if key < 128 => {
                let held = &mut self.held[key as usize];
                *held = held.saturating_sub(1);
                if *held == 0 {
                    self.midi(0x80, key, byte(velocity), offset);
                }
            }
            EventKind::PitchBend { semitones } => {
                let range = self.bend_range.max(0.01);
                let v = (8192.0 + semitones / range * 8192.0)
                    .round()
                    .clamp(0.0, 16383.0) as u16;
                self.midi(0xe0, (v & 0x7f) as u8, (v >> 7) as u8, offset);
            }
            EventKind::PitchBendRange { semitones } => {
                self.bend_range = semitones.clamp(0.0, 127.0);
                let whole = semitones.trunc() as u8;
                let cents = ((semitones.fract()) * 100.0).round() as u8;
                for (cc, v) in [
                    (101, 0),
                    (100, 0),
                    (6, whole),
                    (38, cents),
                    (101, 127),
                    (100, 127),
                ] {
                    self.midi(0xb0, cc, v, offset);
                }
            }
            EventKind::ChannelPressure { value } => self.midi(0xd0, byte(value), 0, offset),
            EventKind::PolyPressure { key, value } => self.midi(0xa0, key, byte(value), offset),
            EventKind::Controller { number, value } if number < 120 => {
                self.midi(0xb0, number, byte(value), offset)
            }
            EventKind::ResetExpression => {
                self.midi(0xe0, 0, 64, offset);
                self.midi(0xd0, 0, 0, offset);
            }
            EventKind::AllNotesOff => {
                self.held = [0; 128];
                self.midi(0xb0, 123, 0, offset);
            }
            EventKind::AllSoundOff => {
                self.held = [0; 128];
                self.midi(0xb0, 120, 0, offset);
            }
            // Per-note expression has no MIDI 1.0 form on one channel.
            _ => {}
        }
    }

    fn set_param_at(&self, id: ParamId, value: f32, offset: u32) {
        let Some(p) = self.shared.descriptor.param(id) else {
            return;
        };
        if value.is_finite() {
            let value = value.clamp(p.min, p.max);
            if let Some(i) = self
                .shared
                .descriptor
                .params
                .iter()
                .position(|p| p.id == id)
            {
                self.shared.host_sent[i].store(value.to_bits(), Ordering::Relaxed);
            }
            self.shared.unit.set_param(id, value, offset);
        }
    }

    /// Renders `left`/`right` (`n <= max_block` frames) through the unit.
    fn render(&mut self, left: &mut [f32], right: &mut [f32]) -> bool {
        let n = left.len();
        if self.kind == DeviceKind::Effect {
            // SAFETY: no render is running; the unit reads this only inside
            // the call below.
            let input = unsafe { &mut *self.input };
            input.left[..n].copy_from_slice(left);
            input.right[..n].copy_from_slice(right);
            input.frames = n;
        }
        let bytes = (n * 4) as u32;
        let mut list = StereoList {
            count: 2,
            buffers: [
                AudioBuffer {
                    mNumberChannels: 1,
                    mDataByteSize: bytes,
                    mData: left.as_mut_ptr().cast(),
                },
                AudioBuffer {
                    mNumberChannels: 1,
                    mDataByteSize: bytes,
                    mData: right.as_mut_ptr().cast(),
                },
            ],
        };
        // SAFETY: plain C data; zero is valid for every field.
        let mut time: AudioTimeStamp = unsafe { std::mem::zeroed() };
        time.mSampleTime = self.sample_time;
        time.mFlags = AudioTimeStampFlags::SampleTimeValid;
        let mut flags = AudioUnitRenderActionFlags(0);
        // SAFETY: the list points at `n` writable frames per channel, and
        // `StereoList` starts like `AudioBufferList`.
        let status = unsafe {
            AudioUnitRender(
                self.shared.unit.raw(),
                &mut flags,
                NonNull::from(&mut time),
                0,
                n as u32,
                NonNull::from(&mut list).cast(),
            )
        };
        if status != 0 {
            return false;
        }
        // A unit may hand back buffers of its own instead of filling ours.
        for (i, out) in [left, right].into_iter().enumerate() {
            let buf = &list.buffers[i];
            if !buf.mData.is_null() && buf.mData != out.as_mut_ptr().cast() {
                let room = (buf.mDataByteSize as usize / 4).min(n);
                // SAFETY: the unit's buffer holds `mDataByteSize` bytes.
                let src = unsafe { std::slice::from_raw_parts(buf.mData.cast::<f32>(), room) };
                out[..room].copy_from_slice(src);
            }
        }
        true
    }
}

impl Device for AuDevice {
    fn descriptor(&self) -> &'static DeviceDescriptor {
        self.shared.descriptor
    }

    /// Reconfigures the unit when the rate or block size changed.
    fn prepare(&mut self, sample_rate: f32, max_block: usize) {
        let max_block = max_block.max(1);
        if sample_rate == self.sample_rate && max_block == self.max_block {
            return;
        }
        let unit = &self.shared.unit;
        unit.uninitialize();
        let ok = unit
            .set_format(f64::from(sample_rate), self.kind == DeviceKind::Effect)
            .and_then(|()| unit.set_max_frames(max_block as u32))
            .and_then(|()| unit.initialize());
        if ok.is_err() {
            self.shared.render_errors.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: no render runs during prepare.
        let input = unsafe { &mut *self.input };
        input.left.resize(max_block, 0.0);
        input.right.resize(max_block, 0.0);
        self.sample_rate = sample_rate;
        self.max_block = max_block;
        self.read_timing();
    }

    fn reset(&mut self) {
        self.held = [0; 128];
        self.shared.unit.reset();
    }

    fn set_param(&mut self, id: ParamId, value: f32) {
        self.set_param_at(id, value, 0);
    }

    fn param(&self, id: ParamId) -> f32 {
        self.shared
            .unit
            .param(id)
            .or_else(|| self.shared.descriptor.param(id).map(|p| p.default))
            .unwrap_or(0.0)
    }

    fn process(
        &mut self,
        _ctx: &ProcessContext,
        events: &[DeviceEvent],
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let frames = left.len().min(right.len());
        let mut next = 0;
        let mut pos = 0;
        while pos < frames {
            let n = (frames - pos).min(self.max_block);
            let last = pos + n == frames;
            while next < events.len() && (last || (events[next].offset as usize) < pos + n) {
                let e = events[next];
                let offset = (e.offset as usize).saturating_sub(pos).min(n - 1) as u32;
                self.send(&e.kind, offset);
                next += 1;
            }
            let (l, r) = (&mut left[pos..pos + n], &mut right[pos..pos + n]);
            if !self.render(l, r) {
                self.shared.render_errors.fetch_add(1, Ordering::Relaxed);
                if self.kind == DeviceKind::Instrument {
                    l.fill(0.0);
                    r.fill(0.0);
                }
                // An effect that fails passes its input through untouched.
            }
            self.sample_time += n as f64;
            pos += n;
        }
    }

    fn latency(&self) -> u32 {
        self.shared.latency.load(Ordering::Relaxed)
    }

    fn tail_seconds(&self) -> Option<f32> {
        match self.shared.tail.load(Ordering::Relaxed) {
            u32::MAX => None,
            bits => Some(f32::from_bits(bits)),
        }
    }
}

impl Drop for AuDevice {
    fn drop(&mut self) {
        // The handle may keep the unit alive: detach the input first.
        if self.kind == DeviceKind::Effect {
            let _ = self
                .shared
                .unit
                .set_input_callback(None, std::ptr::null_mut());
        }
        // SAFETY: allocated in `load`; the unit no longer refers to it.
        drop(unsafe { Box::from_raw(self.input) });
    }
}

impl std::fmt::Debug for AuDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuDevice")
            .field("unit", &self.shared.info.id)
            .field("sample_rate", &self.sample_rate)
            .field("max_block", &self.max_block)
            .finish_non_exhaustive()
    }
}

/// Main-thread access to a loaded unit.
#[derive(Clone)]
pub struct AuHandle {
    shared: Arc<Shared>,
}

impl AuHandle {
    pub fn descriptor(&self) -> &'static DeviceDescriptor {
        self.shared.descriptor
    }

    pub fn name(&self) -> &str {
        &self.shared.info.name
    }

    pub fn param(&self, id: ParamId) -> Option<f32> {
        self.shared.descriptor.param(id)?;
        self.shared.unit.param(id)
    }

    /// A value as text, with its unit.
    pub fn param_text(&self, id: ParamId, value: f32) -> Option<String> {
        let p = self.shared.params.iter().find(|p| p.id == id)?;
        if !p.choices.is_empty() {
            let i = (value.round() - p.min) as usize;
            return p.choices.get(i).cloned();
        }
        let suffix = match p.unit {
            3 => "%".to_string(),
            4 => " s".to_string(),
            8 => " Hz".to_string(),
            9 => " cents".to_string(),
            13 => " dB".to_string(),
            24 => " ms".to_string(),
            26 => format!(" {}", p.unit_name),
            _ => String::new(),
        };
        let digits = if value.abs() >= 100.0 {
            0
        } else if value.abs() >= 10.0 {
            1
        } else {
            2
        };
        Some(format!("{value:.digits$}{}", suffix.trim_end()))
    }

    pub fn save_state(&self) -> Result<Vec<u8>, AuError> {
        self.shared.unit.save_state()
    }

    pub fn load_state(&self, data: &[u8]) -> Result<(), AuError> {
        self.shared.unit.load_state(data)
    }

    /// Every unit has an editor: its own view, or the generic one.
    pub fn has_editor(&self) -> bool {
        true
    }

    /// Opens the editor in the `NSView` at `parent`, closing one already
    /// open. Main thread only.
    ///
    /// # Safety
    /// `parent` is a live `NSView` that outlives the editor (close it with
    /// [`close_editor`](Self::close_editor) before the view goes).
    pub unsafe fn open_editor(&self, parent: *mut c_void) -> Result<AuEditorSize, AuError> {
        // SAFETY: as the caller promises.
        unsafe { self.open_editor_as(parent, false) }
    }

    /// [`open_editor`](Self::open_editor) with Apple's generic view, even
    /// for a unit with its own (tests).
    ///
    /// # Safety
    /// As for `open_editor`.
    #[doc(hidden)]
    pub unsafe fn open_generic_editor(&self, parent: *mut c_void) -> Result<AuEditorSize, AuError> {
        // SAFETY: as the caller promises.
        unsafe { self.open_editor_as(parent, true) }
    }

    unsafe fn open_editor_as(
        &self,
        parent: *mut c_void,
        generic: bool,
    ) -> Result<AuEditorSize, AuError> {
        self.close_editor();
        // SAFETY: the unit lives as long as `shared`, which the editor's
        // mutex is part of; the caller vouches for `parent`.
        let editor = unsafe { Editor::open(self.shared.unit.raw(), parent, generic) }?;
        let (width, height) = editor.size();
        let resizable = editor.generic;
        self.shared
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        *self.shared.editor.lock().unwrap_or_else(|e| e.into_inner()) = Some(editor);
        Ok(AuEditorSize {
            width,
            height,
            resizable,
        })
    }

    pub fn close_editor(&self) {
        let editor = self
            .shared
            .editor
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(editor);
    }

    /// The open editor's size, in points.
    pub fn editor_size(&self) -> Option<(u32, u32)> {
        self.editor_mut(|e| e.size())
    }

    /// Resizes the open editor as far as it allows; the size it took.
    pub fn set_editor_size(&self, width: u32, height: u32) -> Option<(u32, u32)> {
        self.editor_mut(|e| e.set_size(width, height)).flatten()
    }

    fn editor_mut<T>(&self, f: impl FnOnce(&mut Editor) -> T) -> Option<T> {
        self.shared
            .editor
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .map(f)
    }

    /// Main-thread housekeeping, once a frame: notices the editor
    /// resizing itself and, while it is open, parameters it changed.
    pub fn idle(&self) -> AuIdle {
        let Some(gui_resize) = self.editor_mut(|e| e.take_resize()) else {
            return AuIdle::default();
        };
        let now: Vec<f32> = self
            .shared
            .descriptor
            .params
            .iter()
            .map(|p| self.shared.unit.param(p.id).unwrap_or(f32::NAN))
            .collect();
        let mut seen = self.shared.seen.lock().unwrap_or_else(|e| e.into_inner());
        // A value that moved to what the host last set is the host's own
        // change (automation, say), not one made in the editor. The editor
        // hears of those only when told.
        let mut params_changed = false;
        if seen.len() == now.len() {
            let params = self.shared.descriptor.params.iter();
            for (((was, now), sent_bits), p) in seen
                .iter()
                .zip(&now)
                .zip(&self.shared.host_sent)
                .zip(params)
            {
                if was.to_bits() == now.to_bits() {
                    continue;
                }
                let sent = f32::from_bits(sent_bits.load(Ordering::Relaxed));
                let hosts = (now - sent).abs() <= 1e-6 * sent.abs().max(1.0);
                if !hosts {
                    params_changed = true;
                    // The editor has it now: moving back to the host's
                    // value is an edit too.
                    sent_bits.store(f32::NAN.to_bits(), Ordering::Relaxed);
                } else {
                    self.shared.unit.notify_listeners(p.id);
                }
            }
        }
        *seen = now;
        AuIdle {
            params_changed,
            gui_resize,
        }
    }

    /// Sets a parameter as the unit's editor would, behind the host's
    /// back (tests).
    #[doc(hidden)]
    pub fn set_param_as_editor(&self, id: ParamId, value: f32) {
        self.shared.unit.set_param(id, value, 0);
    }

    /// The same for every handle of one instance.
    pub fn instance_key(&self) -> usize {
        Arc::as_ptr(&self.shared) as usize
    }

    pub fn render_errors(&self) -> u64 {
        self.shared.render_errors.load(Ordering::Relaxed)
    }
}
