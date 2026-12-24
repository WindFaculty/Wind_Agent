//! Bộ máy xếp hạng ứng viên thuần (M4 P5.5, A5 §3.4.3): không IO, không
//! đọc hidden reward — chỉ so sánh bằng chứng thực thi mà tầng IO
//! (bench selector trong VM) thu thập sẵn.
//!
//! Thứ tự xếp hạng (`rank_candidates`), một tiêu chí sau chỉ dùng khi
//! các tiêu chí trước hoà:
//! 1. PRUNE: patch rỗng, không áp được, hoặc build/import hỏng.
//! 2. PRISTINE-RED: probe xanh (hoặc invalid) trên cây pristine bị loại
//!    khỏi tập probe sống sót — không phân biệt ứng viên.
//! 3. OWN-PROBE GATE: ứng viên trượt một probe sống sót của chính nó
//!    đứng dưới mọi ứng viên qua hết probe của mình (nhị phân, không
//!    tính số lượng trượt).
//! 4. REGRESSION: số tên test hỏng mới so với pristine baseline, tăng dần.
//! 5. CROSS PASSES: số probe sống sót qua trên ứng viên, giảm dần.
//! 6. AGREEMENT: mức đồng thuận với đa số mỗi probe — chỉ là tie-break.
//! 7. REVIEW: verdict ready > fix-first > (invalid|none), rồi số finding
//!    Critical mở tăng dần.
//! 8. SIZE: ít dòng đổi hơn, rồi ít tệp đổi hơn.
//!
//! Hoà hết cả tám: giữ thứ tự index (ổn định) và báo `tie`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use windagent_agent_context::review_marker::ReviewVerdict;

/// Một hàng registry của ứng viên sở hữu probe: suy từ `todo_write` mới
/// nhất thành công của ứng viên đó (host trích từ session log — không có
/// file do model tự viết). `key` gồm owner để probe trùng lệnh giữa hai
/// ứng viên vẫn là hai probe phân biệt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeRow {
    pub key: String,
    pub owner: usize,
    pub row_id: String,
    pub kind: String,
    pub probe: String,
}

impl ProbeRow {
    #[must_use]
    pub fn new(
        owner: usize,
        row_id: impl Into<String>,
        kind: impl Into<String>,
        probe: impl Into<String>,
    ) -> Self {
        let row_id = row_id.into();
        Self {
            key: format!("{owner}:{row_id}"),
            owner,
            row_id,
            kind: kind.into(),
            probe: probe.into(),
        }
    }
}

/// Kết quả một lần chạy probe. `Invalid` là lần chạy không kết luận
/// được (timeout, masked, không có exit, pristine đỏ vì lỗi môi
/// trường); `NotRun` là chưa từng chạy (hết ngân sách selector, ứng
/// viên đã bị prune). Cả hai đều không tính là qua.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeOutcomeKind {
    Passed,
    Failed,
    #[default]
    Invalid,
    NotRun,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeOutcome {
    pub probe_key: String,
    pub outcome: ProbeOutcomeKind,
}

impl ProbeOutcome {
    #[must_use]
    pub fn new(probe_key: impl Into<String>, outcome: ProbeOutcomeKind) -> Self {
        Self {
            probe_key: probe_key.into(),
            outcome,
        }
    }
}

/// Kích thước patch: số tệp và dòng thêm/bớt (đếm phía IO từ diff).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchSize {
    pub files: usize,
    pub added: usize,
    pub removed: usize,
    pub bytes: usize,
}

impl PatchSize {
    #[must_use]
    pub fn changed_lines(self) -> usize {
        self.added + self.removed
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        self.files == 0 && self.added == 0 && self.removed == 0 && self.bytes == 0
    }
}

/// Kết quả regression: tên test hỏng trên ứng viên trừ đi tên hỏng có
/// sẵn trên pristine. `ran = false` (không có lệnh regression nào chạy
/// được) cho tập mới rỗng — mọi ứng viên cùng thiếu dữ liệu thì cùng
/// hoà ở tiêu chí này thay vì bị phạt oan.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegressionResult {
    pub ran: bool,
    pub pristine_failures: Vec<String>,
    pub candidate_failures: Vec<String>,
}

impl RegressionResult {
    #[must_use]
    pub fn new_failures(&self) -> Vec<String> {
        if !self.ran {
            return Vec::new();
        }
        let pristine: BTreeSet<&str> = self.pristine_failures.iter().map(String::as_str).collect();
        self.candidate_failures
            .iter()
            .filter(|name| !pristine.contains(name.as_str()))
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
}

/// Đầu vào xếp hạng của một ứng viên — mọi thứ IO đã đo, engine chỉ so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CandidateEval {
    pub index: usize,
    pub patch: PatchSize,
    /// Patch có áp được lên cây base không (IO kiểm `git apply`).
    pub applies: bool,
    /// Build/import check sau khi áp patch (IO đặt; selector bench
    /// không có lệnh build chung nên thường là `true`).
    pub build_ok: bool,
    /// Hàng registry của chính ứng viên này.
    pub rows: Vec<ProbeRow>,
    /// Kết quả probe của chính ứng viên trên cây pristine (base).
    pub pristine: Vec<ProbeOutcome>,
    /// Kết quả probe của chính ứng viên trên ứng viên này.
    pub own: Vec<ProbeOutcome>,
    /// Ma trận chéo: mọi probe (mọi owner) chạy trên ứng viên này.
    pub cross: Vec<ProbeOutcome>,
    pub regression: RegressionResult,
    pub review_verdict: ReviewVerdict,
    pub open_critical: usize,
}

impl Default for CandidateEval {
    fn default() -> Self {
        Self {
            index: 0,
            patch: PatchSize::default(),
            applies: true,
            build_ok: true,
            rows: Vec::new(),
            pristine: Vec::new(),
            own: Vec::new(),
            cross: Vec::new(),
            regression: RegressionResult::default(),
            review_verdict: ReviewVerdict::None,
            open_critical: 0,
        }
    }
}

/// Adapter mỏng cho `candidate_select` trong agent (P5.6): một registry
/// probe dùng chung cho mọi ứng viên (các hàng `todo_write` của phiên
/// hiện tại, owner 0), nên mỗi ứng viên "sở hữu" cùng tập probe đó và
/// ma trận chéo của nó chính là các lần chạy trên nó. Probe chưa chạy
/// được điền `NotRun` thay vì bỏ sót để gate own-probe không bỏ qua nó.
#[must_use]
pub fn eval_from_shared_matrix(
    index: usize,
    rows: &[ProbeRow],
    patch: PatchSize,
    applies: bool,
    pristine: &BTreeMap<String, ProbeOutcomeKind>,
    runs: &BTreeMap<String, ProbeOutcomeKind>,
    regression: RegressionResult,
) -> CandidateEval {
    let outcome = |source: &BTreeMap<String, ProbeOutcomeKind>, key: &str| {
        ProbeOutcome::new(
            key,
            source.get(key).copied().unwrap_or(ProbeOutcomeKind::NotRun),
        )
    };
    let cross: Vec<ProbeOutcome> = rows.iter().map(|row| outcome(runs, &row.key)).collect();
    CandidateEval {
        index,
        patch,
        applies,
        build_ok: true,
        rows: rows.to_vec(),
        pristine: rows.iter().map(|row| outcome(pristine, &row.key)).collect(),
        own: cross.clone(),
        cross,
        regression,
        review_verdict: ReviewVerdict::None,
        open_critical: 0,
    }
}

impl CandidateEval {
    fn prune_reason(&self) -> Option<&'static str> {
        if self.patch.is_empty() {
            Some("empty-patch")
        } else if !self.applies {
            Some("patch-does-not-apply")
        } else if !self.build_ok {
            Some("build-failed")
        } else {
            None
        }
    }
}

/// Tóm tắt đã xếp hạng của một ứng viên (điền vào `selection.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateSummary {
    pub index: usize,
    pub pruned: bool,
    pub prune_reason: Option<String>,
    /// Tổng số probe của chính ứng viên.
    pub own_total: usize,
    /// Số probe của chính ứng viên sống sót qua lọc pristine-red.
    pub pristine_red: usize,
    /// Số probe sống sót của chính mình mà ứng viên trượt.
    pub own_failed: usize,
    /// Probe sống sót (mọi owner) qua trên ứng viên này.
    pub cross_passed: usize,
    pub cross_failed: usize,
    /// Đồng thuận với đa số: `agreement_agree / agreement_compared`
    /// (0 khi không probe nào có đa số phân định được).
    pub agreement_agree: usize,
    pub agreement_compared: usize,
    pub agreement: f64,
    pub regression_ran: bool,
    pub regression_new_failures: usize,
    pub regression_new: Vec<String>,
    pub review_verdict: ReviewVerdict,
    pub open_critical: usize,
    pub patch: PatchSize,
    /// Thứ hạng 1-based trong `Ranking::order`.
    pub rank: usize,
}

/// Kết quả xếp hạng: `order` là index ứng viên tốt nhất trước,
/// `chosen` là ứng viên đầu không bị prune (`None` khi mọi ứng viên
/// đều bị prune — tầng IO fallback về ứng viên 0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ranking {
    pub order: Vec<usize>,
    pub chosen: Option<usize>,
    /// Hai ứng viên đầu hoà cả tám tiêu chí (chỉ thứ tự index phân định).
    pub tie: bool,
    /// Key probe sống sót qua lọc pristine-red, theo (owner, hàng).
    pub surviving_probes: Vec<String>,
    /// Tóm tắt theo thứ tự input.
    pub candidates: Vec<CandidateSummary>,
}

/// Hạng review: ready tốt nhất; invalid và chưa review cùng tệ nhất
/// (cả hai đều không phải verdict dùng được).
fn review_rank(verdict: ReviewVerdict) -> usize {
    match verdict {
        ReviewVerdict::Ready => 0,
        ReviewVerdict::FixFirst => 1,
        ReviewVerdict::Invalid | ReviewVerdict::None => 2,
    }
}

/// So sánh phân số đồng thuận a/b với c/d không dùng float.
fn cmp_fraction(a_num: usize, a_den: usize, b_num: usize, b_den: usize) -> std::cmp::Ordering {
    let left = u128::try_from(a_num).unwrap_or(u128::MAX)
        * u128::try_from(b_den.max(1)).unwrap_or(u128::MAX);
    let right = u128::try_from(b_num).unwrap_or(u128::MAX)
        * u128::try_from(a_den.max(1)).unwrap_or(u128::MAX);
    // Denominator 0 (không có probe đa số nào) tính là phân số 0.
    let left = if a_den == 0 { 0 } else { left };
    let right = if b_den == 0 { 0 } else { right };
    left.cmp(&right)
}

/// Khoá so sánh của một ứng viên (không gồm index — index chỉ là
/// fallback ổn định cuối cùng và không phá vỡ `tie`).
#[derive(PartialEq, Eq)]
struct RankKey {
    pruned: bool,
    own_gate_failed: bool,
    regression_new: usize,
    cross_passed: usize,
    agreement_agree: usize,
    agreement_compared: usize,
    review_rank: usize,
    open_critical: usize,
    changed_lines: usize,
    files: usize,
}

impl RankKey {
    fn cmp_key(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        for ord in [
            self.pruned.cmp(&other.pruned),
            self.own_gate_failed.cmp(&other.own_gate_failed),
            self.regression_new.cmp(&other.regression_new),
            other.cross_passed.cmp(&self.cross_passed),
        ] {
            if ord != Ordering::Equal {
                return ord;
            }
        }
        // Agreement: phân số lớn hơn thắng, chỉ khi cross đã hoà.
        let agree = cmp_fraction(
            other.agreement_agree,
            other.agreement_compared,
            self.agreement_agree,
            self.agreement_compared,
        );
        if agree != Ordering::Equal {
            return agree;
        }
        for ord in [
            self.review_rank.cmp(&other.review_rank),
            self.open_critical.cmp(&other.open_critical),
            self.changed_lines.cmp(&other.changed_lines),
            self.files.cmp(&other.files),
        ] {
            if ord != Ordering::Equal {
                return ord;
            }
        }
        Ordering::Equal
    }
}

/// Xếp hạng thuần theo §3.4.3. Deterministic: cùng input (kể cả thứ tự
/// outcome trong list) cho cùng output; outcome trùng key thì bản ghi
/// sau thắng.
#[must_use]
pub fn rank_candidates(candidates: &[CandidateEval]) -> Ranking {
    // Tập probe sống sót: owner của nó thấy đỏ đúng nghĩa trên pristine.
    let mut surviving: BTreeSet<String> = BTreeSet::new();
    let mut owners: BTreeMap<String, usize> = BTreeMap::new();
    for cand in candidates {
        let pristine: BTreeMap<&str, ProbeOutcomeKind> = cand
            .pristine
            .iter()
            .map(|o| (o.probe_key.as_str(), o.outcome))
            .collect();
        for row in &cand.rows {
            owners.insert(row.key.clone(), row.owner);
            if pristine.get(row.key.as_str()) == Some(&ProbeOutcomeKind::Failed) {
                surviving.insert(row.key.clone());
            }
        }
    }

    // Đa số mỗi probe sống sót qua các ứng viên đã chạy nó (chỉ
    // Passed/Failed; Invalid/NotRun không bỏ phiếu). Hoà phiếu thì
    // probe đó không có đa số và không tính agreement cho ai.
    let mut majority: BTreeMap<String, ProbeOutcomeKind> = BTreeMap::new();
    for key in &surviving {
        let (mut passed, mut failed) = (0usize, 0usize);
        for cand in candidates {
            let outcome = cand
                .cross
                .iter()
                .rev()
                .find(|o| &o.probe_key == key)
                .map(|o| o.outcome);
            match outcome {
                Some(ProbeOutcomeKind::Passed) => passed += 1,
                Some(ProbeOutcomeKind::Failed) => failed += 1,
                _ => {}
            }
        }
        if passed > failed {
            majority.insert(key.clone(), ProbeOutcomeKind::Passed);
        } else if failed > passed {
            majority.insert(key.clone(), ProbeOutcomeKind::Failed);
        }
    }

    let mut keys: Vec<RankKey> = Vec::with_capacity(candidates.len());
    let mut summaries: Vec<CandidateSummary> = Vec::with_capacity(candidates.len());
    for cand in candidates {
        let own_surviving: Vec<&ProbeRow> = cand
            .rows
            .iter()
            .filter(|row| surviving.contains(&row.key))
            .collect();
        let own_map: BTreeMap<&str, ProbeOutcomeKind> = cand
            .own
            .iter()
            .map(|o| (o.probe_key.as_str(), o.outcome))
            .collect();
        let own_failed = own_surviving
            .iter()
            .filter(|row| own_map.get(row.key.as_str()) != Some(&ProbeOutcomeKind::Passed))
            .count();
        let cross_map: BTreeMap<&str, ProbeOutcomeKind> = cand
            .cross
            .iter()
            .map(|o| (o.probe_key.as_str(), o.outcome))
            .collect();
        let mut cross_passed = 0usize;
        let mut cross_failed = 0usize;
        let mut agreement_agree = 0usize;
        let mut agreement_compared = 0usize;
        for key in &surviving {
            match cross_map.get(key.as_str()) {
                Some(ProbeOutcomeKind::Passed) => {
                    cross_passed += 1;
                    if majority.contains_key(key) {
                        agreement_compared += 1;
                        if majority.get(key) == Some(&ProbeOutcomeKind::Passed) {
                            agreement_agree += 1;
                        }
                    }
                }
                Some(ProbeOutcomeKind::Failed) => {
                    cross_failed += 1;
                    if majority.contains_key(key) {
                        agreement_compared += 1;
                        if majority.get(key) == Some(&ProbeOutcomeKind::Failed) {
                            agreement_agree += 1;
                        }
                    }
                }
                _ => {}
            }
        }
        let regression_new = cand.regression.new_failures();
        let prune_reason = cand.prune_reason();
        let agreement = if agreement_compared > 0 {
            agreement_agree as f64 / agreement_compared as f64
        } else {
            0.0
        };
        keys.push(RankKey {
            pruned: prune_reason.is_some(),
            own_gate_failed: own_failed > 0,
            regression_new: regression_new.len(),
            cross_passed,
            agreement_agree,
            agreement_compared,
            review_rank: review_rank(cand.review_verdict),
            open_critical: cand.open_critical,
            changed_lines: cand.patch.changed_lines(),
            files: cand.patch.files,
        });
        summaries.push(CandidateSummary {
            index: cand.index,
            pruned: prune_reason.is_some(),
            prune_reason: prune_reason.map(str::to_string),
            own_total: cand.rows.len(),
            pristine_red: own_surviving.len(),
            own_failed,
            cross_passed,
            cross_failed,
            agreement_agree,
            agreement_compared,
            agreement,
            regression_ran: cand.regression.ran,
            regression_new_failures: regression_new.len(),
            regression_new,
            review_verdict: cand.review_verdict,
            open_critical: cand.open_critical,
            patch: cand.patch,
            rank: 0,
        });
    }

    let mut order: Vec<usize> = (0..candidates.len()).collect();
    order.sort_by(|&a, &b| {
        keys[a]
            .cmp_key(&keys[b])
            .then_with(|| candidates[a].index.cmp(&candidates[b].index))
            .then_with(|| a.cmp(&b))
    });
    for (position, &slot) in order.iter().enumerate() {
        summaries[slot].rank = position + 1;
    }
    let tie = order.len() >= 2 && keys[order[0]] == keys[order[1]];
    let chosen = order
        .first()
        .copied()
        .filter(|&slot| !summaries[slot].pruned)
        .map(|slot| candidates[slot].index);
    Ranking {
        order: order.iter().map(|&slot| candidates[slot].index).collect(),
        chosen,
        tie,
        surviving_probes: surviving.into_iter().collect(),
        candidates: summaries,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(index: usize) -> CandidateEval {
        CandidateEval {
            index,
            patch: PatchSize {
                files: 1,
                added: 10,
                removed: 0,
                bytes: 100,
            },
            ..CandidateEval::default()
        }
    }

    fn row(owner: usize, id: &str) -> ProbeRow {
        ProbeRow::new(owner, id, "spec", "probe-cmd")
    }

    fn out(key: &str, outcome: ProbeOutcomeKind) -> ProbeOutcome {
        ProbeOutcome::new(key, outcome)
    }

    /// Ứng viên sở hữu `own_keys`, thấy pristine/cross như ma trận cho.
    /// `matrix[probe_key]` = outcome trên ứng viên này.
    fn with_matrix(
        index: usize,
        own: &[&str],
        pristine: &[(&str, ProbeOutcomeKind)],
        matrix: &[(&str, ProbeOutcomeKind)],
    ) -> CandidateEval {
        let mut eval = cand(index);
        eval.rows = own.iter().map(|id| row(index, id)).collect();
        eval.pristine = pristine
            .iter()
            .map(|(id, kind)| out(&format!("{index}:{id}"), *kind))
            .collect();
        eval.cross = matrix.iter().map(|(key, kind)| out(key, *kind)).collect();
        eval.own = eval
            .rows
            .iter()
            .filter_map(|r| {
                matrix
                    .iter()
                    .find(|(key, _)| *key == r.key)
                    .map(|(_, kind)| out(&r.key, *kind))
            })
            .collect();
        eval
    }

    #[test]
    fn pristine_green_probe_is_non_discriminating() {
        use ProbeOutcomeKind::{Failed, Invalid, Passed};
        // Probe của ứng viên 0 xanh trên pristine (và một probe invalid
        // vì lỗi môi trường): cả hai bị loại khỏi tập sống sót nên việc
        // ứng viên 0 trượt chúng không hề hạ hạng nó qua own-gate.
        let mut c0 = with_matrix(
            0,
            &["R1", "R2"],
            &[("R1", Passed), ("R2", Invalid)],
            &[("0:R1", Failed), ("0:R2", Failed), ("1:R1", Failed)],
        );
        c0.rows[0].kind = "spec".to_string();
        let c1 = with_matrix(
            1,
            &["R1"],
            &[("R1", Failed)],
            &[("0:R1", Failed), ("0:R2", Failed), ("1:R1", Passed)],
        );
        let ranking = rank_candidates(&[c0, c1]);
        assert_eq!(ranking.surviving_probes, vec!["1:R1".to_string()]);
        assert_eq!(ranking.candidates[0].own_failed, 0);
        assert_eq!(ranking.candidates[0].pristine_red, 0);
        assert_eq!(ranking.candidates[0].own_total, 2);
        // Ứng viên 1 qua probe sống sót duy nhất nên thắng.
        assert_eq!(ranking.chosen, Some(1));
    }

    #[test]
    fn own_probe_failure_demotes_before_cross_passes() {
        use ProbeOutcomeKind::{Failed, Passed};
        // Ứng viên 0 trượt probe của chính nó nhưng qua nhiều probe
        // chéo hơn (3 > 1); own-gate vẫn đặt nó dưới ứng viên 1.
        let c0 = with_matrix(
            0,
            &["A1", "A2", "A3"],
            &[("A1", Failed), ("A2", Failed), ("A3", Failed)],
            &[
                ("0:A1", Failed),
                ("0:A2", Passed),
                ("0:A3", Passed),
                ("1:B1", Passed),
            ],
        );
        let c1 = with_matrix(
            1,
            &["B1"],
            &[("B1", Failed)],
            &[
                ("0:A1", Failed),
                ("0:A2", Failed),
                ("0:A3", Failed),
                ("1:B1", Passed),
            ],
        );
        let ranking = rank_candidates(&[c0, c1]);
        assert_eq!(ranking.candidates[0].cross_passed, 3);
        assert_eq!(ranking.candidates[1].cross_passed, 1);
        assert_eq!(ranking.candidates[0].own_failed, 1);
        assert_eq!(ranking.candidates[1].own_failed, 0);
        assert_eq!(ranking.order, vec![1, 0]);
        assert_eq!(ranking.chosen, Some(1));
    }

    #[test]
    fn regression_new_failures_rank_first() {
        use ProbeOutcomeKind::{Failed, Passed};
        // Cả hai qua own-gate; ứng viên 0 qua nhiều cross hơn nhưng có
        // 2 test hỏng mới (test hỏng sẵn trên pristine bị trừ ra).
        let mut c0 = with_matrix(
            0,
            &["R1"],
            &[("R1", Failed)],
            &[("0:R1", Passed), ("1:R1", Passed)],
        );
        c0.regression = RegressionResult {
            ran: true,
            pristine_failures: vec!["t1".to_string(), "t2".to_string()],
            candidate_failures: vec!["t1".to_string(), "t3".to_string(), "t4".to_string()],
        };
        let mut c1 = with_matrix(
            1,
            &["R1"],
            &[("R1", Failed)],
            &[("0:R1", Failed), ("1:R1", Passed)],
        );
        c1.regression = RegressionResult {
            ran: true,
            pristine_failures: vec!["t1".to_string(), "t2".to_string()],
            candidate_failures: vec!["t1".to_string()],
        };
        let ranking = rank_candidates(&[c0, c1]);
        assert_eq!(ranking.candidates[0].regression_new, vec!["t3", "t4"]);
        assert_eq!(ranking.candidates[0].regression_new_failures, 2);
        assert_eq!(ranking.candidates[1].regression_new_failures, 0);
        assert!(ranking.candidates[0].cross_passed > ranking.candidates[1].cross_passed);
        assert_eq!(ranking.order, vec![1, 0]);
    }

    /// Ba ứng viên, mỗi ứng viên sở hữu một probe; `matrix[probe][cand]`
    /// là kết quả trên ứng viên đó. Mọi probe pristine đều đỏ đúng nghĩa.
    fn three_by_three(matrix: [[bool; 3]; 3]) -> Vec<CandidateEval> {
        use ProbeOutcomeKind::{Failed, Passed};
        let kind = |pass: bool| if pass { Passed } else { Failed };
        let probe_keys = ["0:A", "1:B", "2:C"];
        (0..3)
            .map(|cand| {
                let own_id = ["A", "B", "C"][cand];
                let cross: Vec<(&str, ProbeOutcomeKind)> = probe_keys
                    .iter()
                    .enumerate()
                    .map(|(probe, key)| (*key, kind(matrix[probe][cand])))
                    .collect();
                with_matrix(cand, &[own_id], &[(own_id, Failed)], &cross)
            })
            .collect()
    }

    #[test]
    fn agreement_is_only_a_tie_break() {
        // Ma trận 1: cả ba cùng 2 cross-pass; ứng viên 2 lệch đa số hai
        // lần (1/3) trong khi 0 và 1 theo đa số hết (3/3) — agreement
        // phân định khi cross hoà.
        let cands = three_by_three([
            [true, true, true],
            [true, true, false],
            [false, false, true],
        ]);
        let ranking = rank_candidates(&cands);
        assert!(ranking.candidates.iter().all(|c| c.cross_passed == 2));
        assert_eq!(ranking.candidates[2].agreement, 1.0 / 3.0);
        assert_eq!(ranking.candidates[0].agreement, 1.0);
        assert_eq!(ranking.order, vec![0, 1, 2]);

        // Ma trận 2: ứng viên 0 đồng thuận hơn ứng viên 2 (2/3 > 1/3)
        // nhưng ít cross-pass hơn (1 < 2) — agreement không được vượt
        // mặt cross-pass, ứng viên 2 vẫn đứng trên.
        let cands = three_by_three([
            [true, true, false],
            [false, true, true],
            [false, false, true],
        ]);
        let ranking = rank_candidates(&cands);
        assert_eq!(ranking.candidates[0].cross_passed, 1);
        assert_eq!(ranking.candidates[2].cross_passed, 2);
        assert!(ranking.candidates[0].agreement > ranking.candidates[2].agreement);
        assert_eq!(ranking.order, vec![1, 2, 0]);
    }

    #[test]
    fn review_then_size_tie_break() {
        use ProbeOutcomeKind::{Failed, Passed};
        // Mọi ứng viên hoà tới agreement (ma trận toàn qua). Review
        // thắng size: ready thắng fix-first dù patch lớn hơn; trong
        // nhóm ready, ít Critical mở thắng trước, rồi tới patch nhỏ.
        let mut cands: Vec<CandidateEval> = (0..4)
            .map(|index| {
                with_matrix(
                    index,
                    &["R1"],
                    &[("R1", Failed)],
                    &[
                        ("0:R1", Passed),
                        ("1:R1", Passed),
                        ("2:R1", Passed),
                        ("3:R1", Passed),
                    ],
                )
            })
            .collect();
        cands[0].review_verdict = ReviewVerdict::FixFirst;
        cands[0].patch = PatchSize {
            files: 1,
            added: 2,
            removed: 0,
            bytes: 10,
        };
        cands[1].review_verdict = ReviewVerdict::Ready;
        cands[1].patch = PatchSize {
            files: 5,
            added: 100,
            removed: 0,
            bytes: 900,
        };
        cands[2].review_verdict = ReviewVerdict::Ready;
        cands[2].patch = PatchSize {
            files: 2,
            added: 10,
            removed: 0,
            bytes: 90,
        };
        cands[3].review_verdict = ReviewVerdict::Ready;
        cands[3].open_critical = 2;
        cands[3].patch = PatchSize {
            files: 1,
            added: 1,
            removed: 0,
            bytes: 9,
        };

        let ranking = rank_candidates(&cands);
        // ready+0 critical, nhỏ trước; ready+2 critical; fix-first cuối
        // dù patch nhỏ nhất trong nhóm ready.
        assert_eq!(ranking.order, vec![2, 1, 3, 0]);
        assert_eq!(ranking.chosen, Some(2));
        assert!(!ranking.tie);
    }

    #[test]
    fn prune_empty_or_unapplied_patch_ranks_last() {
        use ProbeOutcomeKind::{Failed, Passed};
        let mut c0 = with_matrix(
            0,
            &["R1"],
            &[("R1", Failed)],
            &[("0:R1", Passed), ("1:R1", Passed)],
        );
        c0.patch = PatchSize::default();
        let mut c1 = with_matrix(
            1,
            &["R1"],
            &[("R1", Failed)],
            &[("0:R1", Passed), ("1:R1", Passed)],
        );
        c1.applies = false;
        let ranking = rank_candidates(&[c0.clone(), c1]);
        assert_eq!(
            ranking.candidates[0].prune_reason.as_deref(),
            Some("empty-patch")
        );
        assert!(ranking.candidates[0].pruned);
        assert_eq!(ranking.chosen, None);

        let c1 = with_matrix(
            1,
            &["R1"],
            &[("R1", Failed)],
            &[("0:R1", Passed), ("1:R1", Passed)],
        );
        let ranking = rank_candidates(&[c0, c1]);
        assert_eq!(ranking.order, vec![1, 0]);
        assert_eq!(ranking.chosen, Some(1));
        assert_eq!(ranking.candidates[0].rank, 2);
    }

    #[test]
    fn identical_candidates_tie_by_index() {
        use ProbeOutcomeKind::{Failed, Passed};
        let make = |index: usize| {
            with_matrix(
                index,
                &["R1"],
                &[("R1", Failed)],
                &[("0:R1", Passed), ("1:R1", Passed)],
            )
        };
        let ranking = rank_candidates(&[make(0), make(1)]);
        assert_eq!(ranking.order, vec![0, 1]);
        assert!(ranking.tie);
        assert_eq!(ranking.chosen, Some(0));
        assert_eq!(ranking.candidates[0].rank, 1);
        assert_eq!(ranking.candidates[1].rank, 2);
        // Không ứng viên nào: chosen None, không panic.
        let empty = rank_candidates(&[]);
        assert_eq!(empty.chosen, None);
        assert!(!empty.tie);
    }

    #[test]
    fn shared_matrix_adapter_fills_not_run_and_own_from_cross() {
        use ProbeOutcomeKind::{Failed, Passed};
        let rows = vec![
            ProbeRow::new(0, "R1", "spec", "p1"),
            ProbeRow::new(0, "R2", "spec", "p2"),
        ];
        let pristine = BTreeMap::from([("0:R1".to_string(), Failed)]);
        let runs = BTreeMap::from([("0:R1".to_string(), Passed)]);
        let eval = eval_from_shared_matrix(
            2,
            &rows,
            PatchSize {
                files: 1,
                added: 3,
                removed: 1,
                bytes: 9,
            },
            true,
            &pristine,
            &runs,
            RegressionResult::default(),
        );
        assert_eq!(eval.pristine[1].outcome, ProbeOutcomeKind::NotRun);
        assert_eq!(eval.cross[0].outcome, Passed);
        assert_eq!(eval.own, eval.cross);
        // Ứng viên thắng probe survived duy nhất, ứng viên kia trượt nó.
        let other = eval_from_shared_matrix(
            3,
            &rows,
            PatchSize {
                files: 1,
                added: 3,
                removed: 1,
                bytes: 9,
            },
            true,
            &pristine,
            &BTreeMap::from([("0:R1".to_string(), Failed)]),
            RegressionResult::default(),
        );
        let ranking = rank_candidates(&[other, eval]);
        assert_eq!(ranking.chosen, Some(2));
    }
}
