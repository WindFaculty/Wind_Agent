//! Capacity admission for finite devices (WA04.P3.T3).
//!
//! GPU, encoder and disk space are admitted by measured capacity, not by
//! "try it and see". A request is refused when it would exceed the device's
//! advertised capacity, and held units are released when the work ends.

use super::identity::ResourceKey;
use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionError {
    UnknownResource(ResourceKey),
    Exhausted {
        key: ResourceKey,
        available: u32,
        requested: u32,
    },
    ZeroCapacity(ResourceKey),
}

impl fmt::Display for AdmissionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AdmissionError::UnknownResource(key) => write!(f, "no capacity registered for {key}"),
            AdmissionError::Exhausted {
                key,
                available,
                requested,
            } => write!(
                f,
                "resource {key} has {available} units available, {requested} requested"
            ),
            AdmissionError::ZeroCapacity(key) => {
                write!(f, "resource {key} advertises zero capacity")
            }
        }
    }
}

impl std::error::Error for AdmissionError {}

/// Per-resource capacity ledger. Admission is atomic per resource: either the
/// full request is admitted or nothing is charged.
#[derive(Debug, Default, Clone)]
pub struct CapacityLedger {
    capacity: BTreeMap<ResourceKey, u32>,
    held: BTreeMap<ResourceKey, u32>,
}

impl CapacityLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, key: ResourceKey, total: u32) {
        self.capacity.insert(key, total);
    }

    pub fn capacity_of(&self, key: &ResourceKey) -> Option<u32> {
        self.capacity.get(key).copied()
    }

    pub fn held_of(&self, key: &ResourceKey) -> u32 {
        self.held.get(key).copied().unwrap_or(0)
    }

    pub fn available(&self, key: &ResourceKey) -> Option<u32> {
        self.capacity
            .get(key)
            .map(|total| total.saturating_sub(self.held_of(key)))
    }

    pub fn admit(&mut self, key: &ResourceKey, units: u32) -> Result<(), AdmissionError> {
        let total = *self
            .capacity
            .get(key)
            .ok_or_else(|| AdmissionError::UnknownResource(key.clone()))?;
        if total == 0 {
            return Err(AdmissionError::ZeroCapacity(key.clone()));
        }
        let available = total.saturating_sub(self.held_of(key));
        if units > available {
            return Err(AdmissionError::Exhausted {
                key: key.clone(),
                available,
                requested: units,
            });
        }
        self.held
            .entry(key.clone())
            .and_modify(|held| *held += units)
            .or_insert(units);
        Ok(())
    }

    pub fn release(&mut self, key: &ResourceKey, units: u32) {
        if let Some(held) = self.held.get_mut(key) {
            *held = held.saturating_sub(units);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::identity::{canonicalize, ResourceKind};

    fn key(kind: ResourceKind, raw: &str) -> ResourceKey {
        canonicalize(kind, raw).unwrap()
    }

    #[test]
    fn disk_admission_uses_declared_capacity() {
        let mut ledger = CapacityLedger::new();
        let disk = key(ResourceKind::Disk, "c:");
        ledger.register(disk.clone(), 100);
        ledger.admit(&disk, 60).unwrap();
        assert_eq!(ledger.available(&disk), Some(40));
        assert_eq!(
            ledger.admit(&disk, 50),
            Err(AdmissionError::Exhausted {
                key: disk.clone(),
                available: 40,
                requested: 50,
            })
        );
        ledger.release(&disk, 60);
        assert_eq!(ledger.available(&disk), Some(100));
    }

    #[test]
    fn gpu_and_encoder_are_admitted_independently() {
        let mut ledger = CapacityLedger::new();
        let gpu = key(ResourceKind::Gpu, "gpu0");
        let encoder = key(ResourceKind::Encoder, "nvenc0");
        ledger.register(gpu.clone(), 1);
        ledger.register(encoder.clone(), 2);
        ledger.admit(&gpu, 1).unwrap();
        assert_eq!(
            ledger.admit(&gpu, 1),
            Err(AdmissionError::Exhausted {
                key: gpu,
                available: 0,
                requested: 1,
            })
        );
        ledger.admit(&encoder, 2).unwrap();
    }
}
