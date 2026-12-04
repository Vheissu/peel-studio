use std::sync::Arc;

use peel_dsp::{Device, ParamId, SampleBuffer};

use crate::input::MonitorReceiver;
use crate::plan::{ChannelIndex, RenderPlan, Slot, TrackIndex};

/// Control-to-engine messages. Sent through a bounded lock-free queue and
/// applied at the start of the next block, in order.
pub enum EngineCommand {
    /// Activate a new plan at the next block boundary. The previous plan is
    /// returned through [`Retired::Plan`].
    SetPlan(Box<RenderPlan>),
    /// Plan and delay storage prepared together on the control thread.
    SetCompensatedPlan {
        plan: Box<RenderPlan>,
        compensation: Box<crate::compensation::Compensation>,
    },
    /// Reconfigure delays after a device changes its reported latency.
    SetCompensation(Box<crate::compensation::Compensation>),
    /// Replace secondary output taps; allocation and stream setup are control-side.
    SetOutputRoutes(Box<crate::output::OutputTaps>),
    /// Install a device that was created and `prepare`d (at the engine's
    /// sample rate and max block) on the control thread. Any device already
    /// in the slot is retired.
    InstallDevice {
        slot: Slot,
        device: Box<dyn Device>,
    },
    /// Transfer an instance back to the control thread for a requested restart.
    SuspendDevice {
        slot: Slot,
        token: u64,
    },
    /// Handle-owned install acknowledgement, independent of latency value.
    InstallCompensatedDevice {
        slot: Slot,
        device: Box<dyn Device>,
        generation: u64,
    },
    RemoveCompensatedDevice {
        slot: Slot,
        generation: u64,
    },
    /// Remove and retire the device in a slot.
    RemoveDevice {
        slot: Slot,
    },
    SetParam {
        slot: Slot,
        id: ParamId,
        value: f32,
    },
    /// Replace a sampler's sample; the previous one is retired.
    SetSample {
        slot: Slot,
        sample: Option<Arc<SampleBuffer>>,
    },
    /// Replace a sampler's slice points; the previous ones are retired.
    SetSlices {
        slot: Slot,
        slices: Option<peel_dsp::Slices>,
    },
    /// Bypass an insert effect (instruments ignore this).
    SetBypass {
        slot: Slot,
        bypass: bool,
    },

    SetChannelGain {
        channel: ChannelIndex,
        gain: f32,
    },
    SetChannelPan {
        channel: ChannelIndex,
        pan: f32,
    },
    SetChannelMute {
        channel: ChannelIndex,
        muted: bool,
    },
    SetTrackGain {
        track: TrackIndex,
        gain: f32,
    },
    SetTrackPan {
        track: TrackIndex,
        pan: f32,
    },
    SetTrackMute {
        track: TrackIndex,
        muted: bool,
    },
    /// Level of a track's `send`-th post-fader send (linear).
    SetSendGain {
        track: TrackIndex,
        send: u16,
        gain: f32,
    },

    Play,
    /// Click `bars` bars at the tempo of the current position, then play
    /// from it, starting on the exact sample the count ends. The clicks
    /// sound whether or not the metronome is on (when monitoring is), and
    /// the transport does not report playing until the count ends, so input
    /// capture starts with the music. Stop and Pause cancel the count; Seek
    /// moves where playback will start.
    PlayCountIn {
        bars: u32,
    },
    /// Stop and release notes; position stays where it is.
    Pause,
    /// Stop, release notes and return to `return_to` (quarter notes).
    Stop {
        return_to: f64,
    },
    /// Move the playhead (quarter notes). Sounding notes are released.
    Seek {
        beat: f64,
    },
    Metronome {
        enabled: bool,
    },
    /// Live performance input (computer keyboard, on-screen keys, MIDI in).
    /// Routed to the device in `slot` regardless of transport state.
    LiveNote {
        slot: Slot,
        key: u8,
        velocity: f32,
        on: bool,
    },
    /// Audition a sample on the preview route (excluded from export).
    /// `None` stops the preview. The previous sample is retired.
    Preview {
        sample: Option<Arc<SampleBuffer>>,
        gain: f32,
    },
    /// Release every voice everywhere and reset sustain (does not edit data).
    Panic,
    /// Connect (or, with `None`, disconnect) the monitor FIFO that an audio
    /// input feeds. The previous one is retired. See [`crate::input`].
    SetInputMonitor(Option<Box<MonitorReceiver>>),
}

/// Engine-to-control messages carrying objects that must be freed off the
/// audio thread.
pub enum Retired {
    Plan(Box<RenderPlan>),
    Compensation(Box<crate::compensation::Compensation>),
    Device(Box<dyn Device>),
    RestartDevice {
        slot: Slot,
        token: u64,
        device: Box<dyn Device>,
    },
    Sample(Arc<SampleBuffer>),
    Slices(peel_dsp::Slices),
    Monitor(Box<MonitorReceiver>),
    OutputRoutes(Box<crate::output::OutputTaps>),
}
