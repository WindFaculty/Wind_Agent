//! Bridges the store's persistent budget ledger to the gateway trait.

use std::sync::Arc;

use windagent_gateway::BudgetLedger;
use windagent_store::BudgetLedger as StoreLedger;

pub struct HostBudgetLedger {
    inner: StoreLedger,
}

impl HostBudgetLedger {
    pub fn open(path: &std::path::Path) -> std::io::Result<Arc<Self>> {
        let ledger =
            StoreLedger::open(path).map_err(|error| std::io::Error::other(error.to_string()))?;
        Ok(Arc::new(Self { inner: ledger }))
    }
}

impl BudgetLedger for HostBudgetLedger {
    fn reserve(&self, budget_id: &str, period_key: &str, micros: u64) -> Option<u64> {
        self.inner
            .reserve(budget_id, period_key, micros)
            .map_err(|error| eprintln!("windagent-runtime-host: budget reserve failed: {error}"))
            .ok()
    }

    fn settle(&self, reservation: Option<u64>, micros: u64) {
        let Some(reservation) = reservation else {
            return;
        };
        if let Err(error) = self.inner.settle(reservation, micros) {
            eprintln!("windagent-runtime-host: budget settle failed: {error}");
        }
    }

    fn release(&self, reservation: Option<u64>) {
        let Some(reservation) = reservation else {
            return;
        };
        if let Err(error) = self.inner.release(reservation) {
            eprintln!("windagent-runtime-host: budget release failed: {error}");
        }
    }

    fn totals(&self, budget_id: &str, period_key: &str) -> (u64, u64) {
        self.inner
            .totals(budget_id, period_key)
            .unwrap_or_else(|error| {
                eprintln!("windagent-runtime-host: budget totals failed: {error}");
                (0, 0)
            })
    }
}
