//! `DeviceDescriptor`s for VST3 plugins.
//!
//! A plugin's parameters are only known once it is created, but the
//! `Device` trait wants a `&'static DeviceDescriptor`, so each distinct
//! layout is built once and leaked, and loading the same plugin again finds
//! it in the cache.

use std::sync::{Mutex, PoisonError};

use peel_dsp::{DeviceDescriptor, DeviceKind, ParamDescriptor, Taper, Unit};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ParamSpec {
    pub(crate) id: u32,
    pub(crate) name: String,
    pub(crate) group: String,
    /// Stepped parameters are their step index, 0 to `steps`; others are
    /// their normalised value, 0 to 1.
    pub(crate) steps: i32,
    pub(crate) default: f32,
    pub(crate) automatable: bool,
    pub(crate) choices: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DescriptorSpec {
    pub(crate) type_id: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) kind: DeviceKind,
    pub(crate) params: Vec<ParamSpec>,
}

impl DescriptorSpec {
    fn matches(&self, d: &DeviceDescriptor) -> bool {
        self.type_id == d.type_id
            && self.name == d.name
            && self.description == d.description
            && self.kind == d.kind
            && self.params.len() == d.params.len()
            && self.params.iter().zip(d.params).all(|(s, p)| {
                s.id == p.id
                    && s.name == p.name
                    && s.group == p.group
                    && s.steps.max(1) as f32 == p.max
                    && s.default == p.default
                    && s.automatable == p.automatable
                    && s.choices
                        .iter()
                        .map(String::as_str)
                        .eq(p.choices.iter().copied())
            })
    }

    fn leak(self) -> &'static DeviceDescriptor {
        fn leak_str(s: String) -> &'static str {
            Box::leak(s.into_boxed_str())
        }
        let params: Vec<ParamDescriptor> = self
            .params
            .into_iter()
            .map(|p| {
                let choices: Vec<&'static str> = p.choices.into_iter().map(leak_str).collect();
                ParamDescriptor {
                    id: p.id,
                    // The VST3 id in decimal: stable across plugin versions.
                    key: leak_str(p.id.to_string()),
                    name: leak_str(p.name),
                    group: leak_str(p.group),
                    min: 0.0,
                    max: p.steps.max(1) as f32,
                    default: p.default,
                    unit: Unit::None,
                    taper: Taper::Linear,
                    choices: Box::leak(choices.into_boxed_slice()),
                    automatable: p.automatable,
                }
            })
            .collect();
        Box::leak(Box::new(DeviceDescriptor {
            type_id: leak_str(self.type_id),
            name: leak_str(self.name),
            description: leak_str(self.description),
            category: "VST3",
            kind: self.kind,
            version: 1,
            params: Box::leak(params.into_boxed_slice()),
        }))
    }
}

static CACHE: Mutex<Vec<&'static DeviceDescriptor>> = Mutex::new(Vec::new());

/// The descriptor of the last loaded instance of `type_id` (`vst3:<id>`).
pub fn cached_descriptor(type_id: &str) -> Option<&'static DeviceDescriptor> {
    let cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    cache.iter().rev().find(|d| d.type_id == type_id).copied()
}

/// The cached descriptor equal to `spec`, leaking a new one only for a
/// layout not seen before.
pub(crate) fn intern(spec: DescriptorSpec) -> &'static DeviceDescriptor {
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(i) = cache.iter().position(|d| spec.matches(d)) {
        // Most recent last, so lookups by type id find it.
        let d = cache.remove(i);
        cache.push(d);
        return d;
    }
    let d = spec.leak();
    cache.push(d);
    d
}
