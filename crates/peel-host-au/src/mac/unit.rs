//! One live Audio Unit instance and the property calls made on it.

use std::ffi::{CStr, c_void};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};

use objc2_audio_toolbox::{
    AURenderCallback, AURenderCallbackStruct, AudioComponentInstanceDispose,
    AudioComponentInstanceNew, AudioUnit, AudioUnitGetParameter, AudioUnitGetProperty,
    AudioUnitGetPropertyInfo, AudioUnitInitialize, AudioUnitParameterInfo,
    AudioUnitParameterOptions, AudioUnitParameterUnit, AudioUnitReset, AudioUnitSetParameter,
    AudioUnitSetProperty, AudioUnitUninitialize, kAudioUnitProperty_ClassInfo,
    kAudioUnitProperty_Latency, kAudioUnitProperty_MaximumFramesPerSlice,
    kAudioUnitProperty_OfflineRender, kAudioUnitProperty_ParameterInfo,
    kAudioUnitProperty_ParameterList, kAudioUnitProperty_ParameterValueStrings,
    kAudioUnitProperty_SetRenderCallback, kAudioUnitProperty_StreamFormat,
    kAudioUnitProperty_TailTime, kAudioUnitScope_Global, kAudioUnitScope_Input,
    kAudioUnitScope_Output,
};
use objc2_core_audio_types::{AudioStreamBasicDescription, kAudioFormatLinearPCM};
use objc2_core_foundation::{
    CFArray, CFData, CFPropertyList, CFPropertyListCreateData, CFPropertyListCreateWithData,
    CFPropertyListFormat, CFRetained, CFString,
};

use crate::AuError;

/// Native-endian packed float, one buffer per channel.
const FLOAT_NON_INTERLEAVED: u32 = 1 | 8 | 32;

/// An instance, disposed of when dropped.
pub(crate) struct Unit {
    raw: AudioUnit,
    initialized: AtomicBool,
}

// SAFETY: an Audio Unit may be called from any thread; Peel keeps
// configuration on the main thread and rendering on the audio thread.
unsafe impl Send for Unit {}
unsafe impl Sync for Unit {}

/// One parameter as the unit describes it.
#[derive(Clone, Debug)]
pub(crate) struct ParamInfo {
    pub id: u32,
    pub name: String,
    pub unit: u32,
    pub unit_name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub writable: bool,
    pub logarithmic: bool,
    pub choices: Vec<String>,
}

impl Unit {
    pub(crate) fn new(component: objc2_audio_toolbox::AudioComponent) -> Result<Unit, AuError> {
        let mut raw: AudioUnit = std::ptr::null_mut();
        // SAFETY: `component` comes from the registry; `raw` is writable.
        let status = unsafe { AudioComponentInstanceNew(component, NonNull::from(&mut raw)) };
        AuError::check(status, "creating the Audio Unit")?;
        if raw.is_null() {
            return Err(AuError::Other("the Audio Unit could not be created".into()));
        }
        Ok(Unit {
            raw,
            initialized: AtomicBool::new(false),
        })
    }

    pub(crate) fn raw(&self) -> AudioUnit {
        self.raw
    }

    fn set<T>(&self, id: u32, scope: u32, element: u32, value: &T) -> i32 {
        // SAFETY: `value` is a live `T` of the size given.
        unsafe {
            AudioUnitSetProperty(
                self.raw,
                id,
                scope,
                element,
                (value as *const T).cast(),
                std::mem::size_of::<T>() as u32,
            )
        }
    }

    fn get<T: Copy>(&self, id: u32, scope: u32, element: u32, mut value: T) -> Option<T> {
        let mut size = std::mem::size_of::<T>() as u32;
        // SAFETY: `value` is writable for `size` bytes.
        let status = unsafe {
            AudioUnitGetProperty(
                self.raw,
                id,
                scope,
                element,
                NonNull::from(&mut value).cast(),
                NonNull::from(&mut size),
            )
        };
        (status == 0 && size as usize == std::mem::size_of::<T>()).then_some(value)
    }

    /// Stereo float at `sample_rate` on bus 0 of the output, and of the
    /// input for effects.
    pub(crate) fn set_format(&self, sample_rate: f64, input: bool) -> Result<(), AuError> {
        let asbd = AudioStreamBasicDescription {
            mSampleRate: sample_rate,
            mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: FLOAT_NON_INTERLEAVED,
            mBytesPerPacket: 4,
            mFramesPerPacket: 1,
            mBytesPerFrame: 4,
            mChannelsPerFrame: 2,
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        AuError::check(
            self.set(
                kAudioUnitProperty_StreamFormat,
                kAudioUnitScope_Output,
                0,
                &asbd,
            ),
            "setting the stereo output format",
        )?;
        if input {
            AuError::check(
                self.set(
                    kAudioUnitProperty_StreamFormat,
                    kAudioUnitScope_Input,
                    0,
                    &asbd,
                ),
                "setting the stereo input format",
            )?;
        }
        Ok(())
    }

    pub(crate) fn set_max_frames(&self, frames: u32) -> Result<(), AuError> {
        AuError::check(
            self.set(
                kAudioUnitProperty_MaximumFramesPerSlice,
                kAudioUnitScope_Global,
                0,
                &frames,
            ),
            "setting the block size",
        )
    }

    pub(crate) fn set_input_callback(
        &self,
        proc_: AURenderCallback,
        refcon: *mut c_void,
    ) -> Result<(), AuError> {
        let callback = AURenderCallbackStruct {
            inputProc: proc_,
            inputProcRefCon: refcon,
        };
        AuError::check(
            self.set(
                kAudioUnitProperty_SetRenderCallback,
                kAudioUnitScope_Input,
                0,
                &callback,
            ),
            "connecting the input",
        )
    }

    /// Main thread only, like every configuration call.
    pub(crate) fn initialize(&self) -> Result<(), AuError> {
        if !self.initialized.load(Ordering::Acquire) {
            // SAFETY: the unit is live.
            AuError::check(
                unsafe { AudioUnitInitialize(self.raw) },
                "initializing the Audio Unit",
            )?;
            self.initialized.store(true, Ordering::Release);
        }
        Ok(())
    }

    pub(crate) fn uninitialize(&self) {
        if self.initialized.swap(false, Ordering::AcqRel) {
            // SAFETY: the unit is live and was initialized.
            unsafe { AudioUnitUninitialize(self.raw) };
        }
    }

    pub(crate) fn reset(&self) {
        // SAFETY: the unit is live.
        unsafe { AudioUnitReset(self.raw, kAudioUnitScope_Global, 0) };
    }

    pub(crate) fn set_offline(&self, offline: bool) -> bool {
        let value = u32::from(offline);
        self.set(
            kAudioUnitProperty_OfflineRender,
            kAudioUnitScope_Global,
            0,
            &value,
        ) == 0
    }

    pub(crate) fn latency_seconds(&self) -> f64 {
        self.get(
            kAudioUnitProperty_Latency,
            kAudioUnitScope_Global,
            0,
            0.0f64,
        )
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(0.0)
    }

    pub(crate) fn tail_seconds(&self) -> Option<f64> {
        self.get(
            kAudioUnitProperty_TailTime,
            kAudioUnitScope_Global,
            0,
            0.0f64,
        )
        .filter(|v| v.is_finite() && *v >= 0.0)
    }

    pub(crate) fn param(&self, id: u32) -> Option<f32> {
        let mut value = 0.0f32;
        // SAFETY: `value` is writable.
        let status = unsafe {
            AudioUnitGetParameter(
                self.raw,
                id,
                kAudioUnitScope_Global,
                0,
                NonNull::from(&mut value),
            )
        };
        (status == 0).then_some(value)
    }

    /// Safe on the audio thread: it takes effect `offset` frames into the
    /// next render.
    pub(crate) fn set_param(&self, id: u32, value: f32, offset: u32) {
        // SAFETY: the unit is live.
        unsafe { AudioUnitSetParameter(self.raw, id, kAudioUnitScope_Global, 0, value, offset) };
    }

    /// Tells the unit's views and other listeners that a parameter changed
    /// (setting one does not). Main thread.
    pub(crate) fn notify_listeners(&self, id: u32) {
        let mut param = objc2_audio_toolbox::AudioUnitParameter {
            mAudioUnit: self.raw,
            mParameterID: id,
            mScope: kAudioUnitScope_Global,
            mElement: 0,
        };
        // SAFETY: `param` names a live unit; no sending listener.
        unsafe {
            objc2_audio_toolbox::AUParameterListenerNotify(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                NonNull::from(&mut param),
            )
        };
    }

    /// The global parameters, in the unit's order.
    pub(crate) fn params(&self) -> Vec<ParamInfo> {
        let mut size = 0u32;
        // SAFETY: the out pointers are valid.
        let status = unsafe {
            AudioUnitGetPropertyInfo(
                self.raw,
                kAudioUnitProperty_ParameterList,
                kAudioUnitScope_Global,
                0,
                &mut size,
                std::ptr::null_mut(),
            )
        };
        if status != 0 || size == 0 {
            return Vec::new();
        }
        let mut ids = vec![0u32; size as usize / 4];
        let mut got = (ids.len() * 4) as u32;
        // SAFETY: `ids` holds `got` bytes.
        let status = unsafe {
            AudioUnitGetProperty(
                self.raw,
                kAudioUnitProperty_ParameterList,
                kAudioUnitScope_Global,
                0,
                NonNull::new_unchecked(ids.as_mut_ptr()).cast(),
                NonNull::from(&mut got),
            )
        };
        if status != 0 {
            return Vec::new();
        }
        ids.truncate(got as usize / 4);
        ids.into_iter()
            .filter_map(|id| self.param_info(id))
            .collect()
    }

    fn param_info(&self, id: u32) -> Option<ParamInfo> {
        // SAFETY: plain C data; zero is a valid bit pattern for every field.
        let blank: AudioUnitParameterInfo = unsafe { std::mem::zeroed() };
        let info = self.get(
            kAudioUnitProperty_ParameterInfo,
            kAudioUnitScope_Global,
            id,
            blank,
        )?;
        let flags = info.flags;
        let c_name = {
            // SAFETY: the fixed array is NUL-terminated within its length
            // or used whole.
            let bytes: &[u8; 52] = unsafe { &*(info.name.as_ptr() as *const [u8; 52]) };
            CStr::from_bytes_until_nul(bytes)
                .map(|c| c.to_string_lossy().into_owned())
                .unwrap_or_else(|_| String::from_utf8_lossy(bytes).into_owned())
        };
        let cf_name = take_string(
            info.cfNameString,
            flags.contains(AudioUnitParameterOptions::Flag_CFNameRelease),
        );
        let unit_name = if info.unit == AudioUnitParameterUnit::CustomUnit {
            // The unit name is not ours to release.
            take_string(info.unitName, false)
        } else {
            None
        };
        let name = cf_name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or(c_name)
            .trim()
            .to_string();
        let (min, max) = (info.minValue, info.maxValue);
        if !(min.is_finite() && max.is_finite() && min <= max) {
            return None;
        }
        let choices = match info.unit {
            AudioUnitParameterUnit::Boolean => vec!["Off".to_string(), "On".to_string()],
            AudioUnitParameterUnit::Indexed => self.value_strings(id, min, max),
            _ if flags.contains(AudioUnitParameterOptions::Flag_ValuesHaveStrings) => {
                self.value_strings(id, min, max)
            }
            _ => Vec::new(),
        };
        Some(ParamInfo {
            id,
            name: if name.is_empty() {
                format!("Parameter {id}")
            } else {
                name
            },
            unit: info.unit.0,
            unit_name: unit_name.unwrap_or_default(),
            min,
            max,
            default: info.defaultValue.clamp(min, max),
            writable: flags.contains(AudioUnitParameterOptions::Flag_IsWritable),
            logarithmic: flags.contains(AudioUnitParameterOptions::Flag_DisplayLogarithmic),
            choices,
        })
    }

    /// Names for an indexed parameter counting from `min`, when the unit
    /// has one for every step.
    fn value_strings(&self, id: u32, min: f32, max: f32) -> Vec<String> {
        let count = (max - min).round() as usize + 1;
        // Choices are addressed by index from zero.
        if min != 0.0 || count > 128 {
            return Vec::new();
        }
        let Some(array) = self.get(
            kAudioUnitProperty_ParameterValueStrings,
            kAudioUnitScope_Global,
            id,
            std::ptr::null::<CFArray>(),
        ) else {
            return Vec::new();
        };
        let Some(array) = NonNull::new(array as *mut CFArray) else {
            return Vec::new();
        };
        // SAFETY: the property hands over a retained array.
        let array = unsafe { CFRetained::from_raw(array) };
        let n = array.count();
        if n as usize != count {
            return Vec::new();
        }
        (0..n)
            .map(|i| {
                // SAFETY: `i` is within the array.
                let item = unsafe { array.value_at_index(i) };
                // SAFETY: the array holds strings that live as long as it.
                NonNull::new(item as *mut CFString)
                    .map(|s| unsafe { s.as_ref() }.to_string())
                    .unwrap_or_default()
            })
            .collect()
    }

    /// The unit's whole state as a binary property list.
    pub(crate) fn save_state(&self) -> Result<Vec<u8>, AuError> {
        let plist = self
            .get(
                kAudioUnitProperty_ClassInfo,
                kAudioUnitScope_Global,
                0,
                std::ptr::null::<CFPropertyList>(),
            )
            .and_then(|p| NonNull::new(p as *mut CFPropertyList))
            .ok_or_else(|| AuError::Other("the Audio Unit did not give its state".into()))?;
        // SAFETY: "ClassInfo" hands over a retained property list.
        let plist = unsafe { CFRetained::from_raw(plist) };
        // SAFETY: the list is live; no error out-pointer is wanted.
        let data = unsafe {
            CFPropertyListCreateData(
                None,
                Some(&plist),
                CFPropertyListFormat::BinaryFormat_v1_0,
                0,
                std::ptr::null_mut(),
            )
        }
        .ok_or_else(|| AuError::Other("the Audio Unit's state could not be written".into()))?;
        Ok(data.to_vec())
    }

    pub(crate) fn load_state(&self, bytes: &[u8]) -> Result<(), AuError> {
        let data = CFData::from_bytes(bytes);
        // SAFETY: `data` is live; no format or error out-pointers.
        let plist = unsafe {
            CFPropertyListCreateWithData(
                None,
                Some(&data),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        }
        .ok_or_else(|| AuError::Other("the saved Audio Unit state is not readable".into()))?;
        let raw: *const CFPropertyList = &*plist;
        AuError::check(
            self.set(
                kAudioUnitProperty_ClassInfo,
                kAudioUnitScope_Global,
                0,
                &raw,
            ),
            "restoring the Audio Unit's state",
        )
    }
}

/// A CFString from a C struct as text, releasing it when `owned`.
fn take_string(s: *const CFString, owned: bool) -> Option<String> {
    let s = NonNull::new(s as *mut CFString)?;
    if owned {
        // SAFETY: the caller hands over this reference.
        Some(unsafe { CFRetained::from_raw(s) }.to_string())
    } else {
        // SAFETY: the string outlives this call.
        Some(unsafe { s.as_ref() }.to_string())
    }
}

impl Drop for Unit {
    fn drop(&mut self) {
        self.uninitialize();
        // SAFETY: the unit is live and not used after this.
        unsafe { AudioComponentInstanceDispose(self.raw) };
    }
}
