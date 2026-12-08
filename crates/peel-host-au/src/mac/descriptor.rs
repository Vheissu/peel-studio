//! `DeviceDescriptor`s for Audio Units, built from a live unit and leaked
//! once per distinct parameter layout, as the CLAP host does.

use std::sync::{Mutex, PoisonError};

use peel_dsp::{DeviceDescriptor, DeviceKind, ParamDescriptor, Taper, Unit};

use super::unit::ParamInfo;

/// AU parameter unit codes Peel shows with a unit of its own.
const HERTZ: u32 = 8;
const CENTS: u32 = 9;
const DECIBELS: u32 = 13;
const SECONDS: u32 = 4;
const MILLISECONDS: u32 = 24;
const OCTAVES: u32 = 21;
const RATIO: u32 = 25;

pub(crate) fn unit_of(code: u32) -> Unit {
    match code {
        HERTZ => Unit::Hertz,
        CENTS => Unit::Cents,
        DECIBELS => Unit::Decibels,
        SECONDS => Unit::Seconds,
        MILLISECONDS => Unit::Milliseconds,
        OCTAVES => Unit::Octaves,
        RATIO => Unit::Ratio,
        _ => Unit::None,
    }
}

#[derive(Clone, Debug, PartialEq)]
struct ParamSpec {
    id: u32,
    name: String,
    min: f32,
    max: f32,
    default: f32,
    unit: u32,
    logarithmic: bool,
    choices: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DescriptorSpec {
    type_id: String,
    name: String,
    description: String,
    kind: DeviceKind,
    params: Vec<ParamSpec>,
}

impl DescriptorSpec {
    /// Writable parameters only: read-only ones are meters.
    pub(crate) fn new(
        type_id: String,
        name: String,
        description: String,
        kind: DeviceKind,
        params: &[ParamInfo],
    ) -> DescriptorSpec {
        DescriptorSpec {
            type_id,
            name,
            description,
            kind,
            params: params
                .iter()
                .filter(|p| p.writable)
                .map(|p| ParamSpec {
                    id: p.id,
                    name: p.name.clone(),
                    min: p.min,
                    max: p.max,
                    default: p.default,
                    unit: p.unit,
                    logarithmic: p.logarithmic && p.min > 0.0,
                    choices: p.choices.clone(),
                })
                .collect(),
        }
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
                    // The AU parameter id in decimal: stable across versions.
                    key: leak_str(p.id.to_string()),
                    name: leak_str(p.name),
                    group: "Parameters",
                    min: p.min,
                    max: p.max,
                    default: p.default,
                    unit: unit_of(p.unit),
                    taper: if p.logarithmic {
                        Taper::Log
                    } else {
                        Taper::Linear
                    },
                    choices: Box::leak(choices.into_boxed_slice()),
                    automatable: true,
                }
            })
            .collect();
        Box::leak(Box::new(DeviceDescriptor {
            type_id: leak_str(self.type_id),
            name: leak_str(self.name),
            description: leak_str(self.description),
            category: "Audio Unit",
            kind: self.kind,
            version: 1,
            params: Box::leak(params.into_boxed_slice()),
        }))
    }

    fn matches(&self, d: &DeviceDescriptor) -> bool {
        self.type_id == d.type_id
            && self.name == d.name
            && self.description == d.description
            && self.kind == d.kind
            && self.params.len() == d.params.len()
            && self.params.iter().zip(d.params).all(|(s, p)| {
                s.id == p.id
                    && s.name == p.name
                    && s.min == p.min
                    && s.max == p.max
                    && s.default == p.default
                    && unit_of(s.unit) == p.unit
                    && (s.logarithmic == (p.taper == Taper::Log))
                    && s.choices
                        .iter()
                        .map(String::as_str)
                        .eq(p.choices.iter().copied())
            })
    }
}

static CACHE: Mutex<Vec<&'static DeviceDescriptor>> = Mutex::new(Vec::new());

pub(crate) fn cached(type_id: &str) -> Option<&'static DeviceDescriptor> {
    let cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    cache.iter().rev().find(|d| d.type_id == type_id).copied()
}

pub(crate) fn intern(spec: DescriptorSpec) -> &'static DeviceDescriptor {
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(found) = cache.iter().find(|d| spec.matches(d)) {
        return found;
    }
    let d = spec.leak();
    cache.push(d);
    d
}
