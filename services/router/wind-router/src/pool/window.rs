//! Quota window: a *predicted* ceiling, not a reaction to a 429.
//!
//! A cooldown is evidence — the provider said no, so park the scope until it says
//! when. A window is a forecast: "this subscription key has 3h left of its 5h
//! window and has spent 40% of it". The router can act on that forecast *before*
//! spending an attempt, which is the whole point: an exhausted group is dropped
//! from candidate selection, so it costs no dispatch and no attempt budget.
//!
//! One window per quota group (keys in a group share one upstream quota, so the
//! ceiling is the group's, not the key's). Everything is operator-declared in
//! `WIND_ROUTER_CONFIG` and mirrored into `router_quota_windows` so usage and the
//! reset instant survive a restart:
//!
//! ```json
//! "quota_groups": {
//!   "kira:acct_01": {
//!     "window_seconds": 18000,
//!     "token_ceiling": 400000,
//!     "resets_at_utc": "2026-09-26T18:00:00Z"
//!   }
//! }
//! ```
//!
//! The split that keeps this honest: `window_seconds` / `token_ceiling` /
//! `resets_at_utc` are **configuration**, and `used_tokens` / `used_usd` are
//! **observation**. A reload replaces the former and keeps the latter, so a
//! config edit can never hand back budget the router has already spent.

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use wind_model::domain::{Timestamp, Usage};

use crate::persistence::{QuotaWindowStore, StoreError};

use super::CredentialPool;

/// Scale of the scarcity sort key. Per-mille of the ceiling keeps the ordering
/// key an integer with no float comparison, and 1000 buckets is finer than any
/// real window utilisation.
const SCARCITY_SCALE: u64 = 1_000;

/// One quota group's declared window plus what the router observed against it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuotaWindow {
    /// Quota group this window governs; must match a credential's `quota_group`.
    pub group_id: String,
    /// Length of one window. The next reset is this far after the current reset,
    /// so a restart never shifts the boundary an operator declared.
    pub window_seconds: u64,
    /// Tokens the group may spend inside one window. `0` is treated as *no
    /// tokens left* (see [`QuotaWindow::is_exhausted`]) — never as unlimited.
    pub token_ceiling: u64,
    /// Instant the current window ends.
    pub resets_at_utc: Timestamp,
    /// Tokens the router has **observed** against this window in the current
    /// window. Provider-reported counts only; never an estimate.
    pub used_tokens: u64,
    /// Provider-reported cost observed in the current window. Recorded and
    /// reported, never a gate: the config declares a token ceiling only.
    ///
    /// ponytail: `used_usd` is observability until an operator declares a
    /// `usd_ceiling` for a provider that prices its quota in dollars. It must
    /// not gate before then, because §6.3 forbids trusting a locally computed
    /// number for an access decision. Add `usd_ceiling` to this struct and the
    /// same `is_exhausted` check when a subscription quota is priced, not metered.
    pub used_usd: f64,
}

impl QuotaWindow {
    /// A fresh window, as declared: nothing spent yet.
    pub fn new(
        group_id: impl Into<String>,
        window_seconds: u64,
        token_ceiling: u64,
        resets_at_utc: Timestamp,
    ) -> Self {
        Self {
            group_id: group_id.into(),
            window_seconds,
            token_ceiling,
            resets_at_utc,
            used_tokens: 0,
            used_usd: 0.0,
        }
    }

    /// True when the group has no tokens left in the current window.
    ///
    /// A `0` ceiling is exhausted, not unlimited: a ceiling of zero is the one
    /// value that cannot mean "no limit", and reading it as "no limit" would make
    /// a mistyped `token_ceiling: 0` remove the gate entirely.
    pub fn is_exhausted(&self) -> bool {
        self.used_tokens >= self.token_ceiling
    }

    /// Roll the window forward if `now` is at or past its reset, and report
    /// whether it rolled. Usage goes back to zero because it is scoped to the
    /// window it was spent in.
    ///
    /// Whole windows are skipped arithmetically, so a router that was down for a
    /// week lands on the same boundary grid an operator declared rather than
    /// drifting one window per restart, and the sweep stays O(1) instead of
    /// looping once per elapsed window.
    pub fn roll(&mut self, now: Timestamp) -> bool {
        if now < self.resets_at_utc {
            return false;
        }
        if self.window_seconds == 0 {
            // A zero-length window can never contain a future reset, so there is
            // nothing to advance to. The window stays exhausted instead of
            // spinning: the operator's value is unserviceable, and the honest
            // reading of "every instant is the reset" is "always spent".
            return false;
        }
        let elapsed = now.unix_seconds() - self.resets_at_utc.unix_seconds();
        let windows = (elapsed / self.window_seconds as i64).saturating_add(1);
        let seconds = windows.saturating_mul(self.window_seconds.min(i64::MAX as u64) as i64);
        self.resets_at_utc = match self.resets_at_utc.plus_seconds(seconds) {
            Some(resets_at) => resets_at,
            // A window that cannot be advanced past the year-9999 ceiling of
            // `Timestamp` has no future left; leave the boundary alone and keep
            // the exhaustion, so this cannot silently become unlimited.
            None => return false,
        };
        self.used_tokens = 0;
        self.used_usd = 0.0;
        true
    }

    /// Ascending selection key: how scarce this group is, per-mille of its
    /// ceiling. Lower wins, so it drops straight into the existing
    /// `min()`-over-tuples ordering.
    ///
    /// Used past the ceiling (the last dispatch of a window overshoots before
    /// the group is excluded) it saturates at `SCARCITY_SCALE`.
    pub fn scarcity(&self) -> u64 {
        if self.token_ceiling == 0 {
            return SCARCITY_SCALE;
        }
        self.used_tokens
            .saturating_mul(SCARCITY_SCALE)
            .checked_div(self.token_ceiling)
            .unwrap_or(SCARCITY_SCALE)
            .min(SCARCITY_SCALE)
    }
}

/// What one `acquire` pass needs to know about a quota group, computed once per
/// pass so the candidate loop never re-locks the book per credential.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GroupWindow {
    pub exhausted: bool,
    pub scarcity: u64,
    pub resets_at_utc: Timestamp,
}

/// Per-group window facts for one selection pass.
#[derive(Debug, Default)]
pub(crate) struct WindowView {
    groups: HashMap<String, GroupWindow>,
}

impl WindowView {
    pub(crate) fn get(&self, group: &str) -> Option<GroupWindow> {
        self.groups.get(group).copied()
    }
}

/// The pool's quota windows: one declared window per group, plus the usage the
/// router has observed. Backing state for [`CredentialPool::acquire`], so a
/// restart that reloads the durable rows continues the same window instead of
/// handing the group a fresh ceiling.
///
/// ponytail: one book per process, so with several routers on one database each
/// gates on the spend *it* observed and a peer's dispatches are invisible to it
/// until a restart. The window is therefore a per-process forecast, not a
/// cluster-wide one. Reading `router_quota_windows` on the selection path would
/// close it but puts a SQLite round trip in front of every acquire, so the
/// upgrade path is a periodic refresh (or a per-window `Notify` fed by the
/// existing write) rather than a read-through.
#[derive(Debug, Default)]
pub(crate) struct QuotaWindowBook {
    windows: HashMap<String, QuotaWindow>,
}

impl QuotaWindowBook {
    /// Install/replace the declared windows, keeping observed usage.
    ///
    /// Configuration is the ceiling, the window length and the boundary;
    /// `used_tokens`/`used_usd` are what the router already spent against them.
    /// A reload therefore cannot loosen a window by re-declaring it, and cannot
    /// lose the spend either. Returns the windows as they now stand, so the
    /// caller can mirror them durably.
    pub(crate) fn apply(&mut self, windows: Vec<QuotaWindow>) -> Vec<QuotaWindow> {
        let mut applied = Vec::with_capacity(windows.len());
        for window in windows {
            match self.windows.get_mut(&window.group_id) {
                Some(existing) => {
                    existing.window_seconds = window.window_seconds;
                    existing.token_ceiling = window.token_ceiling;
                    existing.resets_at_utc = window.resets_at_utc;
                    applied.push(existing.clone());
                }
                None => {
                    self.windows.insert(window.group_id.clone(), window.clone());
                    applied.push(window);
                }
            }
        }
        applied
    }

    pub(crate) fn set_usage(&mut self, group_id: &str, used_tokens: u64, used_usd: f64) -> bool {
        match self.windows.get_mut(group_id) {
            Some(window) => {
                window.used_tokens = used_tokens;
                window.used_usd = used_usd;
                true
            }
            // A group with no declared window has nothing to account against.
            // Returning `false` is what keeps the caller from inventing one.
            None => false,
        }
    }

    pub(crate) fn get(&self, group_id: &str) -> Option<&QuotaWindow> {
        self.windows.get(group_id)
    }

    /// Snapshot the per-group facts, rolling every expired window on the way.
    /// Returns the windows that actually rolled so the caller can persist the
    /// zeroed usage — a reset that is not written down is a reset a peer router
    /// (or the next boot) does not know about.
    pub(crate) fn view(&mut self, now: Timestamp) -> (WindowView, Vec<QuotaWindow>) {
        let mut groups = HashMap::with_capacity(self.windows.len());
        let mut rolled = Vec::new();
        for window in self.windows.values_mut() {
            if window.roll(now) {
                rolled.push(window.clone());
            }
            groups.insert(
                window.group_id.clone(),
                GroupWindow {
                    exhausted: window.is_exhausted(),
                    scarcity: window.scarcity(),
                    resets_at_utc: window.resets_at_utc,
                },
            );
        }
        (WindowView { groups }, rolled)
    }
}

impl CredentialPool {
    /// Attach the durable mirror and resume the declared windows in it, in the
    /// only order that is correct: **policy first, then observation**.
    ///
    /// `apply_windows` writes through, so declaring before reading would publish
    /// a fresh `used_tokens = 0` over what the router had already spent, and the
    /// restart would hand the group its whole ceiling back. Doing both here means
    /// no caller can get that order wrong.
    ///
    /// A store that cannot be read fails the call rather than starting with an
    /// empty window: a resume that silently starts at zero is a quota ceiling
    /// removed without anybody deciding to remove it.
    ///
    /// A group the configuration no longer declares is left alone — removing a
    /// window is an operator decision, and resurrecting a deleted ceiling on the
    /// next boot would re-enable a gate the operator took away.
    pub fn attach_window_store(
        &self,
        store: Arc<QuotaWindowStore>,
        windows: Vec<QuotaWindow>,
    ) -> Result<(), StoreError> {
        let resumed = store.load_all()?;
        *self.inner.lock_window_store() = Some(store);
        self.apply_windows(windows);
        for window in resumed {
            if self.set_window_usage(&window.group_id, window.used_tokens, window.used_usd) {
                tracing::info!(
                    component = "wind-router",
                    event = "quota_window.resumed",
                    quota_group = %window.group_id,
                    used_tokens = window.used_tokens,
                    "quota window resumed with the usage it already spent"
                );
            }
        }
        Ok(())
    }

    /// Declare the quota windows from configuration (a reload, or an operator
    /// edit). A group with no entry here has no window: the pool holds no opinion
    /// about it and never excludes it.
    ///
    /// A group with no declared window is not a silent "unlimited" — every group
    /// is visible with `window: null` through [`Self::quota_window`] and
    /// [`Self::quota_windows`], so "no window declared" is a state an operator
    /// can read rather than an absence they have to infer.
    pub fn apply_windows(&self, windows: Vec<QuotaWindow>) {
        let applied = self.inner.lock_windows().apply(windows);
        for window in &applied {
            self.inner.persist_window(window);
        }
    }

    /// Overlay durable usage for a declared group. The overlay is not written
    /// back — the durable row already holds these numbers.
    pub fn set_window_usage(&self, group_id: &str, used_tokens: u64, used_usd: f64) -> bool {
        self.inner
            .lock_windows()
            .set_usage(group_id, used_tokens, used_usd)
    }

    /// One group's window, or `None` when it declares none.
    pub fn quota_window(&self, quota_group: &str) -> Option<QuotaWindow> {
        self.inner.lock_windows().get(quota_group).cloned()
    }

    /// Every declared window, ordered by group so a reader sees a stable list.
    pub fn quota_windows(&self) -> Vec<QuotaWindow> {
        let mut windows: Vec<QuotaWindow> = self
            .inner
            .lock_windows()
            .windows
            .values()
            .cloned()
            .collect();
        windows.sort_by(|left, right| left.group_id.cmp(&right.group_id));
        windows
    }

    /// Bank the usage one dispatch observed against its group's window.
    ///
    /// Only **observed** usage counts, and an estimate is not observed: §6.3's
    /// estimator derives `input_tokens`/`output_tokens` from `ceil(chars / 4)` as
    /// well as the cost, so an `Estimated` usage is a local guess at the tokens
    /// too. A window is a hard access gate, and a guess that is 40% low in CJK
    /// hands the group budget nobody granted — the wrong direction to be wrong
    /// in. So an `Estimated` usage banks **nothing**, tokens included, and
    /// `used_usd` comes from `Usage::reported_cost_usd()`, which refuses an
    /// estimate on its own.
    ///
    /// The consequence is stated rather than hidden: a provider that reports no
    /// usage never advances its window, so `used_tokens` sits at whatever real
    /// dispatches banked. The gate is then the operator's to apply by hand
    /// through `PUT /v1/admin/quota-windows/{group}` — the same number, entered
    /// by someone who knows it, rather than one the router guessed.
    ///
    /// Returns the window as it now stands for the durable write-back, or `None`
    /// when nothing was banked: either the group declares no window, or the
    /// observation was not one a ceiling may be built from.
    pub fn record_window_usage(&self, quota_group: &str, usage: &Usage) -> Option<QuotaWindow> {
        if usage.is_estimated() {
            return None;
        }
        // `reconciled()` fills `total_tokens` only when the provider gave both
        // components, so a partial report banks nothing rather than a guess.
        let observed = usage.clone().reconciled().total_tokens?;
        let reported_usd = usage.reported_cost_usd().unwrap_or(0.0);
        let mut book = self.inner.lock_windows();
        let window = book.windows.get_mut(quota_group)?;
        // Roll first: usage belongs to the window it was spent in, and an
        // operator write (or a long quiet period) can leave the stored boundary
        // behind the clock.
        window.roll(Timestamp::now_utc());
        window.used_tokens = window.used_tokens.saturating_add(observed);
        window.used_usd += reported_usd;
        let window = window.clone();
        drop(book);
        self.inner.persist_window(&window);
        Some(window)
    }
}
