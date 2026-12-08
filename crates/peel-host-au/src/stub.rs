//! Audio Units exist only on macOS: elsewhere nothing loads.

use peel_dsp::{Device, DeviceDescriptor, DeviceEvent, ParamId, ProcessContext};

use crate::{AuError, AuPluginInfo};

/// Never constructed off macOS.
#[derive(Debug)]
pub enum AuDevice {}

#[derive(Clone)]
pub enum AuHandle {}

impl AuDevice {
    pub fn load(_: &AuPluginInfo, _: f32, _: usize) -> Result<AuDevice, AuError> {
        Err(AuError::Unsupported)
    }
    pub fn handle(&self) -> AuHandle {
        match *self {}
    }
    pub fn info(&self) -> &AuPluginInfo {
        match *self {}
    }
    pub fn set_offline_render(&mut self, _: bool) -> bool {
        match *self {}
    }
    pub fn load_state(&self, _: &[u8]) -> Result<(), AuError> {
        match *self {}
    }
    pub fn render_errors(&self) -> u64 {
        match *self {}
    }
}

impl Device for AuDevice {
    fn descriptor(&self) -> &'static DeviceDescriptor {
        match *self {}
    }
    fn prepare(&mut self, _: f32, _: usize) {
        match *self {}
    }
    fn reset(&mut self) {
        match *self {}
    }
    fn set_param(&mut self, _: ParamId, _: f32) {
        match *self {}
    }
    fn param(&self, _: ParamId) -> f32 {
        match *self {}
    }
    fn process(&mut self, _: &ProcessContext, _: &[DeviceEvent], _: &mut [f32], _: &mut [f32]) {
        match *self {}
    }
}

impl AuHandle {
    pub fn descriptor(&self) -> &'static DeviceDescriptor {
        match *self {}
    }
    pub fn name(&self) -> &str {
        match *self {}
    }
    pub fn param(&self, _: ParamId) -> Option<f32> {
        match *self {}
    }
    pub fn param_text(&self, _: ParamId, _: f32) -> Option<String> {
        match *self {}
    }
    pub fn save_state(&self) -> Result<Vec<u8>, AuError> {
        match *self {}
    }
    pub fn load_state(&self, _: &[u8]) -> Result<(), AuError> {
        match *self {}
    }
    pub fn instance_key(&self) -> usize {
        match *self {}
    }
    pub fn render_errors(&self) -> u64 {
        match *self {}
    }
}
