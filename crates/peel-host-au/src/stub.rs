//! Audio Units exist only on macOS: elsewhere nothing loads.

use peel_dsp::{Device, DeviceDescriptor, DeviceEvent, ParamId, ProcessContext};

use crate::{AuError, AuPluginInfo};

/// Never constructed off macOS. Not an empty enum, so code that handles
/// one is not unreachable to the compiler (which would warn in hosts).
#[derive(Debug)]
pub struct AuDevice(());

#[derive(Clone)]
pub struct AuHandle(());

const NEVER: &str = "Audio Units are only loaded on macOS";

impl AuDevice {
    pub fn load(_: &AuPluginInfo, _: f32, _: usize) -> Result<AuDevice, AuError> {
        Err(AuError::Unsupported)
    }
    pub fn handle(&self) -> AuHandle {
        unreachable!("{NEVER}")
    }
    pub fn info(&self) -> &AuPluginInfo {
        unreachable!("{NEVER}")
    }
    pub fn set_offline_render(&mut self, _: bool) -> bool {
        unreachable!("{NEVER}")
    }
    pub fn load_state(&self, _: &[u8]) -> Result<(), AuError> {
        unreachable!("{NEVER}")
    }
    pub fn render_errors(&self) -> u64 {
        unreachable!("{NEVER}")
    }
}

impl Device for AuDevice {
    fn descriptor(&self) -> &'static DeviceDescriptor {
        unreachable!("{NEVER}")
    }
    fn prepare(&mut self, _: f32, _: usize) {
        unreachable!("{NEVER}")
    }
    fn reset(&mut self) {
        unreachable!("{NEVER}")
    }
    fn set_param(&mut self, _: ParamId, _: f32) {
        unreachable!("{NEVER}")
    }
    fn param(&self, _: ParamId) -> f32 {
        unreachable!("{NEVER}")
    }
    fn process(&mut self, _: &ProcessContext, _: &[DeviceEvent], _: &mut [f32], _: &mut [f32]) {
        unreachable!("{NEVER}")
    }
}

impl AuHandle {
    pub fn descriptor(&self) -> &'static DeviceDescriptor {
        unreachable!("{NEVER}")
    }
    pub fn name(&self) -> &str {
        unreachable!("{NEVER}")
    }
    pub fn param(&self, _: ParamId) -> Option<f32> {
        unreachable!("{NEVER}")
    }
    pub fn param_text(&self, _: ParamId, _: f32) -> Option<String> {
        unreachable!("{NEVER}")
    }
    pub fn save_state(&self) -> Result<Vec<u8>, AuError> {
        unreachable!("{NEVER}")
    }
    pub fn load_state(&self, _: &[u8]) -> Result<(), AuError> {
        unreachable!("{NEVER}")
    }
    pub fn instance_key(&self) -> usize {
        unreachable!("{NEVER}")
    }
    pub fn render_errors(&self) -> u64 {
        unreachable!("{NEVER}")
    }
}
