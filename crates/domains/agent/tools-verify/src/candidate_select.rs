//! `candidate_select`: chọn ứng viên trong VM bằng ma trận probe (M4 P5.6,
//! A5 §4 Phase A5-P6).
//!
//! Khi một hàng checklist có hai cách đọc đều biện minh được, model commit
//! mỗi cách đọc thành một ref rồi gọi tool này: tool từ chối cây bẩn (thay
//! đổi tracked), ghi HEAD (và branch) hiện tại, checkout từng ứng viên
//! tuần tự trong guest, chạy mọi probe trên từng ứng viên, chạy lại trên
//! cây pristine đúng một lần, khôi phục HEAD gốc trong mọi đường thoát
//! (probe hỏng, timeout, hủy), rồi xếp hạng bằng engine thuần
//! [`crate::selection::rank_candidates`] qua adapter mỏng
//! [`crate::selection::eval_from_shared_matrix`].
//!
//! Mọi lệnh guest đều ủy quyền cho `run_command` như `run_probe` /
//! `run_tests` (policy, phê duyệt và đường VM dùng chung); tool chỉ chạy
//! trong phiên VM — phiên host nhận lỗi ngắn, không phẫu thuật git lên
//! checkout của người dùng. Không bao giờ `git reset --hard`, không xóa
//! branch, không chạm `/opt/windagent/pristine` (chỉ đọc marker
//! `/opt/windagent/base-commit` khi cần suy ref pristine mặc định).
//!
//! `apply: true` checkout tệp của ứng viên thắng mà không di chuyển HEAD
//! (`git diff --binary <head> <ref> | git apply`, xoá cả tệp winner đã xoá). Thao tác đó đổi tệp mà không qua một lời
//! gọi edit, nên kết quả luôn có dòng cố định
//! `CANDIDATE_SELECT applied=<paths>` ngay sau dòng winner (rỗng khi
//! `apply` là false) để tầng ledger nối vào edit ledger: sau apply, mọi
//! probe của hàng phải chạy lại — các lần xanh trước đó đã stale.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use windagent_disk::Sha256Hex;
use windagent_policy_api::Action;
use windagent_session_api::{SessionMode, ToolKind};

use crate::probe_tool::validate_probe_command;
use crate::selection::{
    PatchSize, ProbeOutcomeKind, ProbeRow, Ranking, RegressionResult, eval_from_shared_matrix,
    rank_candidates,
};
use windagent_agent_api::item::Item;
use windagent_agent_api::tool::{
    DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome, ToolSummary, params_schema,
};
use windagent_agent_context::verification::is_masked_command;
use windagent_agent_context::workflow::{parse_failed_tests, verified_rows};
use windagent_tools_exec::exec_tool::RunCommand;

/// Số probe phân biệt mặc định tối đa khi model không truyền `max_probes`.
pub const DEFAULT_MAX_PROBES: usize = 20;
/// Trần cứng số probe phân biệt (A5-P6: tối đa 30 probe).
pub const HARD_MAX_PROBES: usize = 30;
/// Timeout mặc định của mỗi lần chạy probe/regression (giây).
pub const PER_PROBE_TIMEOUT_S: u64 = 300;
/// Ngân sách tổng của cả lần chọn (giây); quá ngưỡng thì dừng và báo
/// `INCONCLUSIVE` thay vì đoán winner từ ma trận dở dang.
pub const TOTAL_BUDGET_S: u64 = 900;
/// Timeout của các lệnh git điều phối (status/rev-parse/checkout...).
const GIT_TIMEOUT_S: u64 = 120;
/// Lệnh suy ref pristine mặc định: marker base-commit của setup snapshot
/// (P3.6) trước, tag `swe-base` sau. Chỉ đọc marker, không chạm cây
/// pristine.
const RESOLVE_PRISTINE_COMMAND: &str = "if [ -f /opt/windagent/base-commit ]; then \
     cat /opt/windagent/base-commit; \
     else git rev-parse --verify -q 'swe-base^{commit}'; fi";
const HEAD_COMMAND: &str = "printf 'HEAD=%s\\n' \"$(git rev-parse HEAD)\"; \
     printf 'BRANCH=%s\\n' \"$(git branch --show-current)\"";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateSpec {
    /// Nhãn ngắn của ứng viên, xuất hiện trong dòng winner.
    pub label: String,
    /// Ref git (branch, tag hoặc commit) đã commit sẵn trong guest.
    #[serde(alias = "ref")]
    pub git_ref: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProbeSpec {
    /// Id hàng (`R1`, ...); bỏ trống thì cấp theo vị trí.
    #[serde(default)]
    pub id: Option<String>,
    /// Lệnh probe nguyên văn chạy trong guest ở thư mục gốc repo.
    #[serde(alias = "probe")]
    pub command: String,
    /// Loại hàng như `kind` của `todo_write`; `regression` được chạy như
    /// lệnh regression thay vì một cột trong ma trận probe.
    #[serde(default)]
    pub kind: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CandidateSelectParams {
    /// Hai (hoặc hơn) ứng viên đã commit, mỗi ứng viên một nhãn và ref.
    pub candidates: Vec<CandidateSpec>,
    /// Probe tường minh `[{id, command}]`. Bỏ trống thì lấy từ các hàng
    /// của lần gọi `todo_write` thành công gần nhất.
    #[serde(default)]
    pub probes: Option<Vec<ProbeSpec>>,
    /// Lệnh regression của vùng chạm; tên test hỏng mới so với pristine
    /// là tiêu chí xếp hạng thứ ba. Bỏ trống thì dùng probe hàng
    /// `kind: regression` (nếu có).
    #[serde(default)]
    pub regression: Option<String>,
    /// Ref pristine; bỏ trống thì suy từ `/opt/windagent/base-commit`
    /// hoặc tag `swe-base`.
    #[serde(default)]
    pub pristine: Option<String>,
    /// Sau khi xếp hạng, checkout tệp của winner vào cây làm việc mà
    /// không di chuyển HEAD. Mặc định false.
    #[serde(default)]
    pub apply: Option<bool>,
    /// Trần số probe phân biệt (mặc định 20, tối đa 30).
    #[serde(default)]
    pub max_probes: Option<u32>,
}

pub struct CandidateSelect;

/// Một probe đã chốt để chạy trên mọi ứng viên.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedProbe {
    id: String,
    command: String,
    kind: String,
}

/// Kế hoạch đã validate xong, sẵn sàng thực thi qua executor.
#[derive(Debug)]
struct SelectionPlan {
    candidates: Vec<CandidateSpec>,
    probes: Vec<ResolvedProbe>,
    regression: Option<String>,
    pristine: Option<String>,
    apply: bool,
    capped_by_max: bool,
}

/// Kết quả một lệnh guest ở tầng ủy quyền (đã rút từ `run_command`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestRun {
    pub exit_code: Option<i64>,
    pub text: String,
    pub cancelled: bool,
    /// Lệnh không thực thi được ở tầng exec (không có summary: VM từ
    /// chối/spawn hỏng) — outcome là `Invalid`, không bao giờ pass.
    pub failed_to_execute: bool,
}

impl GuestRun {
    #[cfg(test)]
    fn ok(exit_code: i32, text: impl Into<String>) -> Self {
        Self {
            exit_code: Some(i64::from(exit_code)),
            text: text.into(),
            cancelled: false,
            failed_to_execute: false,
        }
    }

    fn cancelled() -> Self {
        Self {
            exit_code: None,
            text: String::new(),
            cancelled: true,
            failed_to_execute: false,
        }
    }
}

/// Executor lệnh guest: production ủy quyền cho `run_command`, test dùng
/// fake ghi lại mọi lệnh và trả kết quả đóng hộp theo ngữ cảnh.
pub trait CommandExecutor: Send + Sync {
    fn run<'a>(&'a self, command: String, timeout_s: u64) -> BoxFuture<'a, GuestRun>;

    /// Lệnh khôi phục HEAD gốc: production dùng cancel token mới để lần
    /// checkout khôi phục vẫn chạy được ngay cả khi lượt đã bị hủy.
    fn run_restore<'a>(&'a self, command: String, timeout_s: u64) -> BoxFuture<'a, GuestRun> {
        self.run(command, timeout_s)
    }
}

/// Executor production: mọi lệnh qua `run_command` (policy/VM dùng chung
/// với `run_probe`/`run_tests`), output đầy đủ đọc lại từ CAS khi có ref.
struct RunCommandExecutor<'a> {
    ctx: &'a ToolContext,
}

async fn run_via_run_command(ctx: &ToolContext, command: &str, timeout_s: u64) -> GuestRun {
    let delegated = RunCommand
        .execute(ctx, json!({"command": command, "timeout_s": timeout_s}))
        .await;
    if delegated.cancelled {
        return GuestRun::cancelled();
    }
    let Some(summary) = delegated.summary.clone() else {
        return GuestRun {
            exit_code: None,
            text: delegated.text.clone(),
            cancelled: false,
            failed_to_execute: true,
        };
    };
    let artifact = delegated
        .content_ref
        .clone()
        .or_else(|| summary.artifact.clone());
    let text = artifact
        .as_ref()
        .and_then(|reference| cas_text(ctx, reference))
        .unwrap_or_else(|| delegated.text.clone());
    GuestRun {
        exit_code: summary.exit_code,
        text,
        cancelled: false,
        failed_to_execute: false,
    }
}

/// Đọc text đầy đủ đã spill trong CAS (đã bỏ ANSI); `None` khi không có
/// ref/hỏng/đọc lỗi — caller rơi về text đã định hình của delegate.
fn cas_text(ctx: &ToolContext, reference: &windagent_types::ContentRef) -> Option<String> {
    let hash = Sha256Hex::parse(reference.as_str()).ok()?;
    let bytes = ctx.workspace.objects().get(&hash).ok()?;
    Some(windagent_tools_exec::output::strip_ansi(&String::from_utf8_lossy(&bytes)).into_owned())
}

impl CommandExecutor for RunCommandExecutor<'_> {
    fn run<'a>(&'a self, command: String, timeout_s: u64) -> BoxFuture<'a, GuestRun> {
        Box::pin(async move { run_via_run_command(self.ctx, &command, timeout_s).await })
    }

    fn run_restore<'a>(&'a self, command: String, timeout_s: u64) -> BoxFuture<'a, GuestRun> {
        Box::pin(async move {
            // Cancel token của lượt có thể đã hủy: khôi phục HEAD là việc
            // an toàn phải xong trong mọi đường thoát, nên chạy lệnh khôi
            // phục bằng token mới trên cùng phiên/workspace.
            let restore_ctx = ToolContext {
                session: self.ctx.session.clone(),
                workspace: self.ctx.workspace.clone(),
                turn_id: self.ctx.turn_id.clone(),
                tool_call_id: self.ctx.tool_call_id.clone(),
                cancel: tokio_util::sync::CancellationToken::new(),
                outside_approved: self.ctx.outside_approved.clone(),
                secret_approved: self.ctx.secret_approved,
                network_approved: self.ctx.network_approved,
                bash_job_only_approved: self.ctx.bash_job_only_approved,
                vm: self.ctx.vm.clone(),
            };
            run_via_run_command(&restore_ctx, &command, timeout_s).await
        })
    }
}

/// Báo cáo của một lần chọn: bảng xếp hạng (khi chạy tới nơi), các dòng
/// cố định cho ledger, và mọi lỗi kèm hành động tiếp theo.
#[derive(Debug, Default)]
struct SelectionReport {
    ranking: Option<Ranking>,
    applied: Vec<String>,
    capped: bool,
    inconclusive: Option<String>,
    cancelled: bool,
    restored: bool,
    apply_failed: bool,
    fatal: Option<String>,
    notes: Vec<String>,
    original_head: Option<String>,
    branch: String,
    pristine_ref: Option<String>,
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn checkout_command(git_ref: &str) -> String {
    format!("git checkout --quiet {}", shell_quote(git_ref))
}

fn over_budget(started: Instant) -> bool {
    started.elapsed() >= Duration::from_secs(TOTAL_BUDGET_S)
}

fn clip(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((cut, _)) => format!(
            "{}… [truncated; {} chars total]",
            &text[..cut],
            text.chars().count()
        ),
        None => text.to_string(),
    }
}

/// Validate ref git đủ chặt cho một từ shell đã quote: không rỗng, không
/// khoảng trắng/điều khiển, không bắt đầu bằng `-`, không chứa `..` hay
/// ký tự shell nguy hiểm ngoài dấu phân nhánh thông thường.
fn validate_git_ref(value: &str, field: &str) -> Result<String, String> {
    let value = value.trim();
    let invalid = |why: &str| {
        format!(
            "`{field}` `{value}` is not a usable git ref: {why}. Pass a branch, tag or commit ref (e.g. `candidate-a`, `swe-base`) and call candidate_select again."
        )
    };
    if value.is_empty() {
        return Err(invalid("it is empty"));
    }
    if value.len() > 200 {
        return Err(invalid("it is longer than 200 chars"));
    }
    if value.starts_with('-') {
        return Err(invalid("it starts with `-`"));
    }
    if value.contains("..") {
        return Err(invalid("it contains `..`"));
    }
    if value.chars().any(|ch| {
        ch.is_control()
            || ch.is_whitespace()
            || matches!(
                ch,
                ';' | '|' | '&' | '$' | '>' | '<' | '(' | ')' | '`' | '"' | '\'' | '\\' | ':'
            )
    }) {
        return Err(invalid("it contains whitespace or a shell metacharacter"));
    }
    Ok(value.to_string())
}

fn validate_label(value: &str) -> Result<String, String> {
    let label = value.trim();
    if label.is_empty() || label.len() > 100 || label.chars().any(char::is_control) {
        return Err(format!(
            "candidate label `{value}` is invalid: use 1-100 chars on one line; fix the label and call candidate_select again."
        ));
    }
    Ok(label.to_string())
}

fn valid_probe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
}

/// Probe mặc định từ các hàng cần kiểm chứng của phiên (spec của
/// `spec_write`, hoặc checklist `todo_write` kiểu cũ; dùng chung
/// `workflow::verified_rows`): hàng có `probe` thành một probe dùng chung,
/// giữ nguyên id/kind của hàng.
fn probes_from_items(items: &[(u64, Item)]) -> Option<Vec<ResolvedProbe>> {
    let rows = verified_rows(items);
    if rows.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let Some(command) = row
            .probe
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        else {
            continue;
        };
        let id = if valid_probe_id(row.id.trim()) {
            row.id.trim().to_string()
        } else {
            format!("R{}", index + 1)
        };
        out.push(ResolvedProbe {
            id,
            command: command.to_string(),
            kind: row
                .kind
                .map_or_else(|| "spec".to_string(), |kind| kind.label().to_string()),
        });
    }
    (!out.is_empty()).then_some(out)
}

/// Chốt kế hoạch từ params + items của phiên. Lỗi là text hành động được
/// cho model; chưa lệnh guest nào chạy ở bước này.
fn resolve_plan(
    params: &CandidateSelectParams,
    items: &[(u64, Item)],
    workspace_root: &Path,
) -> Result<SelectionPlan, String> {
    if params.candidates.is_empty() {
        return Err(
            "`candidates` is empty: pass at least two committed candidates as [{label, git_ref}] (commit each reading first, e.g. `git commit -m candidate-a`), then call candidate_select again."
                .to_string(),
        );
    }
    let mut candidates = Vec::with_capacity(params.candidates.len());
    let mut seen_labels = BTreeSet::new();
    let mut seen_refs = BTreeSet::new();
    for candidate in &params.candidates {
        let label = validate_label(&candidate.label)?;
        let git_ref = validate_git_ref(&candidate.git_ref, "git_ref")?;
        if !seen_labels.insert(label.clone()) {
            return Err(format!(
                "candidate label `{label}` appears twice: give each candidate a distinct label and call candidate_select again."
            ));
        }
        if !seen_refs.insert(git_ref.clone()) {
            return Err(format!(
                "candidate git_ref `{git_ref}` appears twice: each candidate needs its own committed ref; fix the refs and call candidate_select again."
            ));
        }
        candidates.push(CandidateSpec { label, git_ref });
    }
    let pristine = match &params.pristine {
        Some(value) => Some(validate_git_ref(value, "pristine")?),
        None => None,
    };
    if let Some(max_probes) = params.max_probes
        && max_probes == 0
    {
        return Err(
            "`max_probes` must be at least 1: pass a positive cap (default 20) or omit it, then call candidate_select again."
                .to_string(),
        );
    }
    let regression_param = match &params.regression {
        Some(value) => {
            let command = value.trim().to_string();
            validate_probe_command(&command, true, workspace_root)?;
            Some(command)
        }
        None => None,
    };

    let raw_probes: Vec<ResolvedProbe> = match &params.probes {
        Some(list) => {
            if list.is_empty() {
                return Err(
                    "`probes` is an empty list: pass at least one discriminating probe as [{id, command}], or omit `probes` to reuse the probes on your spec rows."
                        .to_string(),
                );
            }
            let mut out = Vec::with_capacity(list.len());
            for (index, spec) in list.iter().enumerate() {
                let id = match spec.id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
                    Some(id) if valid_probe_id(id) => id.to_string(),
                    Some(id) => {
                        return Err(format!(
                            "probe id `{id}` is invalid: use 1-32 chars of letters, digits, `-`, `_` or `.` (no spaces or colons), then call candidate_select again."
                        ));
                    }
                    None => format!("R{}", index + 1),
                };
                let command = spec.command.trim().to_string();
                validate_probe_command(&command, true, workspace_root)?;
                let kind = spec
                    .kind
                    .as_deref()
                    .map(str::trim)
                    .filter(|kind| !kind.is_empty())
                    .unwrap_or("spec")
                    .to_ascii_lowercase();
                if kind.len() > 32 || kind.chars().any(char::is_control) {
                    return Err(format!(
                        "probe {id} kind `{kind}` is invalid: use one short token such as `spec` or `regression`, then call candidate_select again."
                    ));
                }
                out.push(ResolvedProbe { id, command, kind });
            }
            out
        }
        None => probes_from_items(items).ok_or_else(|| {
            "no probes to run: pass `probes` explicitly as [{id, command}], or write spec rows carrying a `probe` command with spec_write first (each row's probe asserts its expected value). Nothing was checked out."
                .to_string()
        })?,
    };

    let mut seen_ids = BTreeSet::new();
    for probe in &raw_probes {
        if !seen_ids.insert(probe.id.clone()) {
            return Err(format!(
                "probe id `{}` appears twice: give each probe a distinct id, then call candidate_select again.",
                probe.id
            ));
        }
    }

    // Hàng regression là lệnh regression dùng lại, không phải cột ma trận
    // riêng (như selector của bench): nó nuôi tiêu chí regression thứ ba.
    let mut row_regression: Option<String> = None;
    let mut matrix: Vec<ResolvedProbe> = Vec::new();
    for probe in raw_probes {
        if probe.kind == "regression" {
            if row_regression.is_none() {
                row_regression = Some(probe.command);
            }
        } else {
            matrix.push(probe);
        }
    }
    let regression = regression_param.or(row_regression);
    if matrix.is_empty() && regression.is_none() {
        return Err(
            "no discriminating probes: every row probe is a regression probe and no regression command is set. Give candidate_select at least one non-regression probe that can fail differently on the candidates."
                .to_string(),
        );
    }
    let effective_max = params
        .max_probes
        .map_or(DEFAULT_MAX_PROBES, |value| value as usize)
        .clamp(1, HARD_MAX_PROBES);
    let capped_by_max = matrix.len() > effective_max;
    matrix.truncate(effective_max);

    Ok(SelectionPlan {
        candidates,
        probes: matrix,
        regression,
        pristine,
        apply: params.apply.unwrap_or(false),
        capped_by_max,
    })
}

/// Validate chỉ phần cú pháp params (cho `actions()`): ứng viên/ref/
/// pristine hợp lệ và mọi probe/regression tường minh qua được kiểm tra
/// đường dẫn của `run_probe`. Probe suy từ `todo_write` do `execute` chốt.
fn validate_params_syntax(
    params: &CandidateSelectParams,
    workspace_root: &Path,
) -> Result<(), String> {
    if params.candidates.is_empty() {
        return Err(
            "`candidates` is empty: pass at least two committed candidates as [{label, git_ref}]."
                .to_string(),
        );
    }
    for candidate in &params.candidates {
        validate_label(&candidate.label)?;
        validate_git_ref(&candidate.git_ref, "git_ref")?;
    }
    if let Some(pristine) = &params.pristine {
        validate_git_ref(pristine, "pristine")?;
    }
    if let Some(regression) = &params.regression {
        validate_probe_command(regression.trim(), true, workspace_root)?;
    }
    if let Some(probes) = &params.probes {
        for probe in probes {
            validate_probe_command(probe.command.trim(), true, workspace_root)?;
        }
    }
    Ok(())
}

/// Các dòng sống sót của `git status --short`: mọi dòng khớp dạng XY với
/// X/Y thuộc tập trạng thái git, giữ nguyên văn dòng (kể cả khoảng trắng
/// đầu) để lỗi từ chối nêu đúng dòng đã thấy.
fn parse_status_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| line.trim_end_matches('\r'))
        .filter(|line| {
            let bytes = line.as_bytes();
            bytes.len() >= 4
                && bytes[2] == b' '
                && bytes[..2].iter().all(|byte| {
                    matches!(
                        byte,
                        b' ' | b'M' | b'A' | b'D' | b'R' | b'C' | b'U' | b'T' | b'?' | b'!'
                    )
                })
        })
        .map(str::to_string)
        .collect()
}

/// Đường dẫn của một dòng `git status --short` (bỏ trạng thái, ngoặc kép
/// và phần nguồn của rename `old -> new`).
fn status_line_path(line: &str) -> &str {
    let rest = if line.len() >= 4 { &line[3..] } else { line };
    let rest = rest.strip_prefix('"').unwrap_or(rest).trim_end_matches('"');
    match rest.split_once(" -> ") {
        Some((_, target)) => target.trim().trim_matches('"'),
        None => rest.trim(),
    }
}

/// Dòng tracked bẩn phải từ chối: không phải untracked (`??`) và không
/// thuộc `.windagent/` (thư mục agent tự quản, vd review raw artifact).
fn tracked_dirty_lines(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| {
            !line.starts_with("??") && {
                let path = status_line_path(line).replace('\\', "/");
                path != ".windagent" && !path.starts_with(".windagent/")
            }
        })
        .cloned()
        .collect()
}

/// Đọc `HEAD=<sha>` / `BRANCH=<name>` từ lệnh ghi HEAD (chịu được cả text
/// đã định hình của `run_command` lẫn output thô trong CAS).
fn parse_head_branch(text: &str) -> Option<(String, String)> {
    let mut head: Option<String> = None;
    let mut branch = String::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("HEAD=") {
            head = Some(value.trim().to_string());
        } else if let Some(value) = line.strip_prefix("BRANCH=") {
            branch = value.trim().to_string();
        }
    }
    head.filter(|value| !value.is_empty())
        .map(|head| (head, branch))
}

fn is_hex_token(value: &str) -> bool {
    (7..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Token commit đầu tiên trong text (marker base-commit chỉ chứa một
/// dòng sha; output đã định hình có thể chứa thêm chrome của run_command).
fn first_commit_token(text: &str) -> Option<String> {
    let mut fallback: Option<String> = None;
    for token in text.split_whitespace() {
        let token = token.trim_matches(['"', '\'', ';']);
        if token.len() == 40 && is_hex_token(token) {
            return Some(token.to_string());
        }
        if fallback.is_none() && is_hex_token(token) {
            fallback = Some(token.to_string());
        }
    }
    fallback
}

/// Parse `git diff --numstat`: mỗi dòng `<added>\t<deleted>\t<path>`
/// (binary là `-`). Files/added/removed nuôi `PatchSize`; bytes là tổng
/// độ dài text numstat (đủ để patch rỗng bị prune đúng).
fn parse_numstat(text: &str) -> PatchSize {
    let (mut files, mut added, mut removed) = (0usize, 0usize, 0usize);
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(first), Some(second), Some(_path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let numeric = |value: &str| value == "-" || value.bytes().all(|byte| byte.is_ascii_digit());
        if !numeric(first) || !numeric(second) {
            continue;
        }
        files += 1;
        added += first.parse::<usize>().unwrap_or(0);
        removed += second.parse::<usize>().unwrap_or(0);
    }
    PatchSize {
        files,
        added,
        removed,
        bytes: text.trim().len(),
    }
}

/// Đường dẫn từ `git diff --name-only`: dòng không rỗng, bỏ chrome của
/// text đã định hình khi CAS không có mặt.
fn parse_name_only(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with("exit code:")
                && !line.starts_with("shell:")
                && !line.starts_with("sandbox")
                && !line.starts_with("---")
                && !line.starts_with('[')
        })
        .map(str::to_string)
        .collect()
}

fn outcome_kind(run: &GuestRun, masked: bool) -> ProbeOutcomeKind {
    if masked || run.failed_to_execute {
        return ProbeOutcomeKind::Invalid;
    }
    match run.exit_code {
        Some(0) => ProbeOutcomeKind::Passed,
        Some(_) => ProbeOutcomeKind::Failed,
        None => ProbeOutcomeKind::Invalid,
    }
}

/// Chạy ma trận probe trên cây đang checkout; trả `true` khi bị hủy.
/// Hết ngân sách tổng thì điền `NotRun` cho phần còn lại và đặt cờ capped.
#[allow(clippy::too_many_arguments)]
async fn run_probe_set<E: CommandExecutor>(
    exec: &E,
    probes: &[ResolvedProbe],
    out: &mut BTreeMap<String, ProbeOutcomeKind>,
    started: Instant,
    capped: &mut bool,
) -> bool {
    for probe in probes {
        let key = ProbeRow::new(0, &probe.id, &probe.kind, &probe.command).key;
        if over_budget(started) {
            *capped = true;
            out.entry(key).or_insert(ProbeOutcomeKind::NotRun);
            continue;
        }
        let run = exec.run(probe.command.clone(), PER_PROBE_TIMEOUT_S).await;
        if run.cancelled {
            return true;
        }
        let masked = is_masked_command(&probe.command);
        out.insert(key, outcome_kind(&run, masked));
    }
    false
}

/// Chạy lệnh regression một lần: `(ran, tên test hỏng, cancelled)`.
/// Lệnh masked hoặc không có exit code thì không tính là đã chạy.
async fn run_regression<E: CommandExecutor>(
    exec: &E,
    command: &str,
    started: Instant,
    capped: &mut bool,
) -> (bool, BTreeSet<String>, bool) {
    if over_budget(started) {
        *capped = true;
        return (false, BTreeSet::new(), false);
    }
    let run = exec.run(command.to_string(), PER_PROBE_TIMEOUT_S).await;
    if run.cancelled {
        return (false, BTreeSet::new(), true);
    }
    if run.exit_code.is_none() || run.failed_to_execute || is_masked_command(command) {
        return (false, BTreeSet::new(), false);
    }
    (
        true,
        parse_failed_tests(&run.text).into_iter().collect(),
        false,
    )
}

/// Chạy toàn bộ quá trình chọn qua executor: từ chối cây bẩn, ghi HEAD,
/// checkout tuần tự, chạy probe + pristine một lần, xếp hạng, khôi phục
/// HEAD trong mọi đường thoát rồi mới apply (nếu được yêu cầu).
async fn run_selection<E: CommandExecutor>(exec: &E, plan: &SelectionPlan) -> SelectionReport {
    let started = Instant::now();
    let mut report = SelectionReport {
        capped: plan.capped_by_max,
        restored: true,
        ..SelectionReport::default()
    };

    // 1. Cây phải sạch ở phần tracked; dòng bẩn được nêu nguyên văn.
    let status = exec.run("git status --short".to_string(), 30).await;
    if status.cancelled {
        report.cancelled = true;
        return report;
    }
    if status.exit_code != Some(0) || status.failed_to_execute {
        report.fatal = Some(format!(
            "candidate_select could not read `git status --short` (exit {}): {}. Fix the guest git state (run the command yourself with run_command), then call candidate_select again. Nothing was checked out.",
            status
                .exit_code
                .map_or_else(|| "unknown".to_string(), |code| code.to_string()),
            clip(status.text.trim(), 300)
        ));
        return report;
    }
    let dirty = tracked_dirty_lines(&parse_status_lines(&status.text));
    if !dirty.is_empty() {
        report.fatal = Some(format!(
            "candidate_select refused: the guest tree has tracked changes. Commit or clean them first (never reset --hard), then call candidate_select again. Exact `git status --short` lines:\n{}",
            dirty.join("\n")
        ));
        return report;
    }

    // 2. Ghi HEAD gốc và branch (nếu có) trước mọi checkout.
    let head_run = exec.run(HEAD_COMMAND.to_string(), 30).await;
    if head_run.cancelled {
        report.cancelled = true;
        return report;
    }
    let Some((head, branch)) =
        parse_head_branch(&head_run.text).filter(|_| head_run.exit_code == Some(0))
    else {
        report.fatal = Some(format!(
            "candidate_select could not record the current HEAD (`git rev-parse HEAD`): {}. Run `git rev-parse HEAD` yourself with run_command to check the guest checkout, then call candidate_select again. Nothing was checked out.",
            clip(head_run.text.trim(), 300)
        ));
        return report;
    };
    report.original_head = Some(head.clone());
    report.branch = branch.clone();

    // 3. Ref pristine: tường minh, hoặc suy từ snapshot/tag.
    let pristine_ref = match &plan.pristine {
        Some(value) => Some(value.clone()),
        None => {
            let run = exec.run(RESOLVE_PRISTINE_COMMAND.to_string(), 60).await;
            if run.cancelled {
                report.cancelled = true;
                return report;
            }
            (run.exit_code == Some(0))
                .then(|| first_commit_token(&run.text))
                .flatten()
        }
    };
    if pristine_ref.is_none() {
        report.notes.push(
            "pristine ref unavailable (no /opt/windagent/base-commit and no swe-base tag): no pristine-red filter ran, so the ranking is inconclusive."
                .to_string(),
        );
    }
    report.pristine_ref = pristine_ref.clone();

    // 4. Kích thước patch từng ứng viên so với pristine (prune rỗng).
    let mut patch_sizes: Vec<PatchSize> = Vec::with_capacity(plan.candidates.len());
    let mut applies: Vec<bool> = vec![true; plan.candidates.len()];
    for (index, candidate) in plan.candidates.iter().enumerate() {
        match &pristine_ref {
            Some(pristine) => {
                let command = format!(
                    "git diff --numstat {}..{}",
                    shell_quote(pristine),
                    shell_quote(&candidate.git_ref)
                );
                let run = exec.run(command, 60).await;
                if run.cancelled {
                    report.cancelled = true;
                    return report;
                }
                if run.exit_code == Some(0) && !run.failed_to_execute {
                    patch_sizes.push(parse_numstat(&run.text));
                } else {
                    applies[index] = false;
                    patch_sizes.push(PatchSize::default());
                    report.notes.push(format!(
                        "candidate {}: `git diff --numstat {pristine}..{}` failed (exit {}); it will be pruned as not applying.",
                        candidate.label,
                        candidate.git_ref,
                        run.exit_code.map_or_else(|| "unknown".to_string(), |c| c.to_string())
                    ));
                }
            }
            // Không có mốc pristine thì chỉ khẳng định được "có patch":
            // đặt files=1 để không prune oan, thứ hạng theo kích thước
            // coi như hoà và kết quả đã là INCONCLUSIVE ở trên.
            None => patch_sizes.push(PatchSize {
                files: 1,
                added: 0,
                removed: 0,
                bytes: 1,
            }),
        }
    }

    // 5. Ma trận: checkout từng ứng viên, chạy mọi probe (+ regression).
    let shared_rows: Vec<ProbeRow> = plan
        .probes
        .iter()
        .map(|probe| ProbeRow::new(0, &probe.id, &probe.kind, &probe.command))
        .collect();
    let mut matrix: Vec<BTreeMap<String, ProbeOutcomeKind>> =
        vec![BTreeMap::new(); plan.candidates.len()];
    let mut regression_names: Vec<BTreeSet<String>> = vec![BTreeSet::new(); plan.candidates.len()];
    let mut regression_ran_on: Vec<bool> = vec![false; plan.candidates.len()];
    let mut checkout_attempted = false;

    'candidates: for (index, candidate) in plan.candidates.iter().enumerate() {
        if report.cancelled || !applies[index] {
            continue;
        }
        checkout_attempted = true;
        let run = exec
            .run(checkout_command(&candidate.git_ref), GIT_TIMEOUT_S)
            .await;
        if run.cancelled {
            report.cancelled = true;
            break;
        }
        if run.exit_code != Some(0) || run.failed_to_execute {
            applies[index] = false;
            report.notes.push(format!(
                "candidate {}: checkout of `{}` failed (exit {}); its probes were not run.",
                candidate.label,
                candidate.git_ref,
                run.exit_code
                    .map_or_else(|| "unknown".to_string(), |c| c.to_string())
            ));
            continue;
        }
        if run_probe_set(
            exec,
            &plan.probes,
            &mut matrix[index],
            started,
            &mut report.capped,
        )
        .await
        {
            report.cancelled = true;
            break 'candidates;
        }
        if let Some(regression) = &plan.regression {
            let (ran, names, cancelled) =
                run_regression(exec, regression, started, &mut report.capped).await;
            if cancelled {
                report.cancelled = true;
                break;
            }
            regression_ran_on[index] = ran;
            regression_names[index] = names;
        }
    }

    // 6. Pristine đúng một lần (sau các ứng viên, theo thiết kế P5.6).
    let mut pristine_map: BTreeMap<String, ProbeOutcomeKind> = BTreeMap::new();
    let mut pristine_regression_names: BTreeSet<String> = BTreeSet::new();
    let mut pristine_regression_ran = false;
    if !report.cancelled
        && let Some(pristine) = &pristine_ref
    {
        checkout_attempted = true;
        let run = exec.run(checkout_command(pristine), GIT_TIMEOUT_S).await;
        if run.cancelled {
            report.cancelled = true;
        } else if run.exit_code != Some(0) || run.failed_to_execute {
            report.notes.push(format!(
                "pristine checkout of `{pristine}` failed (exit {}); probes count as Invalid on pristine.",
                run.exit_code.map_or_else(|| "unknown".to_string(), |c| c.to_string())
            ));
            for row in &shared_rows {
                pristine_map.insert(row.key.clone(), ProbeOutcomeKind::Invalid);
            }
        } else {
            if run_probe_set(
                exec,
                &plan.probes,
                &mut pristine_map,
                started,
                &mut report.capped,
            )
            .await
            {
                report.cancelled = true;
            }
            if !report.cancelled
                && let Some(regression) = &plan.regression
            {
                let (ran, names, cancelled) =
                    run_regression(exec, regression, started, &mut report.capped).await;
                pristine_regression_ran = ran;
                pristine_regression_names = names;
                if cancelled {
                    report.cancelled = true;
                }
            }
        }
    }

    // 7. Xếp hạng bằng engine thuần qua adapter ma trận dùng chung.
    let evals: Vec<crate::selection::CandidateEval> = plan
        .candidates
        .iter()
        .enumerate()
        .map(|(index, _)| {
            eval_from_shared_matrix(
                index,
                &shared_rows,
                patch_sizes[index],
                applies[index],
                &pristine_map,
                &matrix[index],
                RegressionResult {
                    ran: pristine_regression_ran && regression_ran_on[index],
                    pristine_failures: pristine_regression_names.iter().cloned().collect(),
                    candidate_failures: regression_names[index].iter().cloned().collect(),
                },
            )
        })
        .collect();
    let ranking = rank_candidates(&evals);
    let inconclusive = if report.capped {
        Some("capped by max_probes or the 900 s total budget; unrun probes are NotRun".to_string())
    } else if pristine_ref.is_none() {
        Some(
            "pristine ref unavailable; no probe could be confirmed red on the pristine tree"
                .to_string(),
        )
    } else if ranking.surviving_probes.is_empty() {
        Some("no probe survived the pristine-red filter; ranking rests on regression, review and size only".to_string())
    } else {
        None
    };
    report.inconclusive = inconclusive;
    report.ranking = Some(ranking);

    // 8. Khôi phục HEAD gốc trong mọi đường thoát đã checkout (kể cả hủy:
    // executor khôi phục dùng cancel token mới ở production).
    if checkout_attempted {
        report.restored = false;
        let restore_ref = if report.branch.is_empty() {
            head.clone()
        } else {
            report.branch.clone()
        };
        let run = exec
            .run_restore(checkout_command(&restore_ref), GIT_TIMEOUT_S)
            .await;
        if run.exit_code == Some(0) && !run.failed_to_execute && !run.cancelled {
            report.restored = true;
        } else {
            report.notes.push(format!(
                "restore of the original HEAD (`git checkout {restore_ref}`) failed (exit {}): check the guest checkout with `git status` and `git checkout {restore_ref}` yourself before continuing.",
                run.exit_code.map_or_else(|| "unknown".to_string(), |c| c.to_string())
            ));
        }
    }

    // 9. Apply winner: checkout tệp mà không di chuyển HEAD, chỉ khi lần
    // chọn không bị hủy và HEAD gốc đã khôi phục xong.
    if plan.apply
        && !report.cancelled
        && report.restored
        && let Some(winner) = report.ranking.as_ref().and_then(|ranking| ranking.chosen)
        && let Some(candidate) = plan.candidates.get(winner)
    {
        let diff_command = format!(
            "git diff --name-only {} {}",
            shell_quote(&head),
            shell_quote(&candidate.git_ref)
        );
        let diff_run = exec.run(diff_command, 60).await;
        if diff_run.cancelled {
            report.cancelled = true;
        } else {
            let paths = if diff_run.exit_code == Some(0) {
                parse_name_only(&diff_run.text)
            } else {
                Vec::new()
            };
            let run = exec
                .run(apply_command(&head, &candidate.git_ref), GIT_TIMEOUT_S)
                .await;
            if run.cancelled {
                report.cancelled = true;
            } else if run.exit_code == Some(0) && !run.failed_to_execute {
                report.applied = paths;
            } else {
                report.apply_failed = true;
                report.notes.push(format!(
                    "apply of winner {} failed (exit {}): the working tree was not changed from the restored HEAD; check `git status` in the guest, then apply manually with `git diff --binary <head> {} | git apply` if still wanted.",
                    candidate.label,
                    run.exit_code.map_or_else(|| "unknown".to_string(), |c| c.to_string()),
                    candidate.git_ref
                ));
            }
        }
    }

    report
}

/// Render bảng kết quả gọn: một dòng một ứng viên theo thứ tự input,
/// rồi `CANDIDATE_SELECT winner=...` ngay tiếp theo là dòng
/// Áp diff HEAD→winner vào cây làm việc (không di chuyển HEAD, không stage).
/// Khác `git checkout <ref> -- .`, cách này xoá cả tệp winner đã xoá, nên
/// cây không bao giờ thành bản lai giữa HEAD và winner.
fn apply_command(head: &str, winner_ref: &str) -> String {
    format!(
        "set -o pipefail; git diff --binary {} {} | git apply --whitespace=nowarn",
        shell_quote(head),
        shell_quote(winner_ref)
    )
}

/// `CANDIDATE_SELECT applied=...` cố định cho edit ledger.
fn render_report(plan: &SelectionPlan, report: &SelectionReport) -> String {
    let Some(ranking) = &report.ranking else {
        return report
            .fatal
            .clone()
            .unwrap_or_else(|| "candidate_select produced no ranking.".to_string());
    };
    let mut text = String::new();
    text.push_str(&format!(
        "CANDIDATE_SELECT candidates={} probes={} capped={} restored={} tie={}\n",
        plan.candidates.len(),
        plan.probes.len(),
        report.capped,
        report.restored,
        ranking.tie
    ));
    if let Some(reason) = &report.inconclusive {
        text.push_str(&format!(
            "CANDIDATE_SELECT status=INCONCLUSIVE reason={reason}\n"
        ));
    }
    for summary in &ranking.candidates {
        let Some(candidate) = plan.candidates.get(summary.index) else {
            continue;
        };
        text.push_str(&format!(
            "candidate={} ref={} rank={} cross_passed={} cross_failed={} own_failed={} pristine_red={} regression_new={} patch_files={} patch_lines={}",
            candidate.label,
            candidate.git_ref,
            summary.rank,
            summary.cross_passed,
            summary.cross_failed,
            summary.own_failed,
            summary.pristine_red,
            summary.regression_new_failures,
            summary.patch.files,
            summary.patch.changed_lines()
        ));
        if let Some(reason) = &summary.prune_reason {
            text.push_str(&format!(" pruned={reason}"));
        }
        text.push('\n');
    }
    for note in &report.notes {
        text.push_str(&format!("note: {note}\n"));
    }
    let winner = ranking
        .chosen
        .and_then(|index| plan.candidates.get(index))
        .map_or("none".to_string(), |candidate| candidate.label.clone());
    text.push_str(&format!("CANDIDATE_SELECT winner={winner}\n"));
    text.push_str(&format!(
        "CANDIDATE_SELECT applied={}\n",
        report.applied.join(",")
    ));
    text.push_str(&format!(
        "CANDIDATE_SELECT head={} branch={}\n",
        report.original_head.as_deref().unwrap_or("unknown"),
        if report.branch.is_empty() {
            "-"
        } else {
            &report.branch
        }
    ));
    if plan.apply && !report.applied.is_empty() {
        text.push_str(
            "After apply, re-run every row probe: earlier green runs are stale because apply changed files without an edit call.\n",
        );
    }
    text.trim_end().to_string()
}

impl Tool for CandidateSelect {
    fn manifest(&self) -> &ToolManifest {
        static MANIFEST: std::sync::OnceLock<ToolManifest> = std::sync::OnceLock::new();
        MANIFEST.get_or_init(|| ToolManifest {
            name: "candidate_select".to_string(),
            description: "Compare committed candidate patches in the VM guest by execution evidence when one checklist row has two defensible readings. Commit each reading first (`git commit -m candidate-a`, then the other as candidate-b), then call with `candidates`: [{label, git_ref}] for every ref and either `probes`: [{id, command}] or nothing (probes then come from your spec rows). Optional `regression`: the touched-area test command compared against pristine; `pristine`: the base ref (default: /opt/windagent/base-commit or the swe-base tag); `apply`: when true, check the winner's files into the working tree without moving HEAD; `max_probes`: cap on distinct probes (default 20, max 30; each probe times out at 300 s and the whole selection at ~900 s). VM sessions only: on a host session this returns an error and touches nothing. The tool refuses a dirty tracked tree (naming the exact `git status --short` lines), records the current HEAD and branch, checks out each candidate in turn, runs every probe on every candidate and once on the pristine ref, ranks with the pure selection engine (prune, own-probe gate, regression, cross passes, agreement, review, size), then restores the original HEAD/branch in every exit path - probe failure, timeout or cancellation included. It never runs `git reset --hard`, never deletes branches and never touches /opt/windagent/pristine. Result: one compact line per candidate, then the fixed lines `CANDIDATE_SELECT winner=<label>` and `CANDIDATE_SELECT applied=<comma-separated paths>` (empty when apply is false). When apply is true the applied paths changed without an edit call, so after apply re-run every row probe: earlier green runs are stale. If the budget or max_probes caps the matrix the result says INCONCLUSIVE instead of guessing a winner from partial runs. Blocked in Plan/Spec mode.".to_string(),
            parameters: params_schema::<CandidateSelectParams>(),
            kind: ToolKind::Exec,
            default_policy: DefaultPolicy::Auto,
        })
    }

    fn actions(&self, args: &Value, ctx: &ToolContext) -> Result<Vec<Action>, String> {
        let params: CandidateSelectParams =
            serde_json::from_value(args.clone()).map_err(|error| error.to_string())?;
        validate_params_syntax(&params, ctx.workspace.display_root())?;
        // Trong VM mọi lệnh guest là Action::Other qua run_command; ở host
        // execute trả lỗi VM-only trước khi chạy lệnh nào. Probe tường
        // minh đã được validate cú pháp/đường dẫn ở trên.
        Ok(vec![Action::Other])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let params: CandidateSelectParams = match serde_json::from_value(args) {
                Ok(params) => params,
                Err(error) => {
                    return ToolOutcome::error(format!("Invalid parameters: {error}"))
                        .without_untrusted();
                }
            };
            match ctx.session.mode() {
                Ok(SessionMode::Normal | SessionMode::Autonomous) => {}
                Ok(mode) => {
                    return ToolOutcome::error(format!(
                        "candidate_select is not available in {mode:?} mode: it checks out committed refs and runs commands in the guest. Call it from a Normal or Autonomous VM session instead."
                    ))
                    .without_untrusted();
                }
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "candidate_select cannot check the session mode: {error}"
                    ))
                    .without_untrusted();
                }
            }
            if ctx.vm.is_none() {
                return ToolOutcome::error(
                    "candidate_select needs a VM session: it checks out candidate refs and runs probes in the guest, so it does not run on host sessions (no git surgery on your host checkout). Call it from a VM session."
                        .to_string(),
                )
                .without_untrusted();
            }
            let items = match ctx.session.items() {
                Ok(items) => items,
                Err(error) => {
                    return ToolOutcome::error(format!(
                        "candidate_select cannot read the session checklist: {error}. Write spec rows with probes via spec_write first, or pass probes explicitly."
                    ))
                    .without_untrusted();
                }
            };
            let plan = match resolve_plan(&params, &items, ctx.workspace.display_root()) {
                Ok(plan) => plan,
                Err(message) => return ToolOutcome::error(message).without_untrusted(),
            };
            let executor = RunCommandExecutor { ctx };
            let report = run_selection(&executor, &plan).await;
            if report.cancelled {
                let mut outcome = ToolOutcome::cancelled().without_untrusted();
                outcome.text = format!(
                    "Đã hủy. candidate_select cancelled; original HEAD restored={}. Re-run candidate_select to finish the comparison.",
                    report.restored
                );
                return outcome;
            }
            if let Some(fatal) = &report.fatal {
                return ToolOutcome::error(fatal.clone()).without_untrusted();
            }
            let text = render_report(&plan, &report);
            let chosen_none = report
                .ranking
                .as_ref()
                .is_none_or(|ranking| ranking.chosen.is_none());
            let is_error = report.inconclusive.is_some()
                || report.apply_failed
                || !report.restored
                || chosen_none;
            let mut outcome = if is_error {
                ToolOutcome::error(text.clone())
            } else {
                ToolOutcome::ok(text.clone())
            };
            outcome.summary = Some(ToolSummary {
                target: "candidate_select".to_string(),
                exit_code: Some(i64::from(is_error)),
                total_bytes: text.len() as u64,
                omitted_bytes: 0,
                artifact: None,
            });
            outcome
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use windagent_toolset::BuiltinTools as _;

    use serde_json::json;
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;
    use windagent_disk::ProfileRoot;
    use windagent_session_api::log::SessionKind;
    use windagent_types::{ItemId, ModelId, ModelRef, ProviderId, ToolCallId, TurnId};
    use windagent_workspace::registry::WorkspaceRegistry;

    use super::*;
    use windagent_agent::session::{Session, SessionParams};
    use windagent_agent_api::item::PersistedToolCall;
    use windagent_agent_api::tool::ToolRegistry;

    const HEAD_SHA: &str = "1111111111111111111111111111111111111111";

    /// Fake executor: ghi mọi lệnh, bám ref đang checkout qua các lệnh
    /// `git checkout`, và trả exit đóng hộp theo (ref hiện tại, token
    /// chứa trong lệnh probe).
    struct FakeExecutor {
        commands: Arc<Mutex<Vec<String>>>,
        current: Arc<Mutex<String>>,
        status: String,
        probe_exit: BTreeMap<(String, String), i32>,
        checkout_exit: BTreeMap<String, i32>,
        cancel_on: Option<String>,
    }

    impl FakeExecutor {
        fn new() -> Self {
            Self {
                commands: Arc::new(Mutex::new(Vec::new())),
                current: Arc::new(Mutex::new("orig".to_string())),
                status: String::new(),
                probe_exit: BTreeMap::new(),
                checkout_exit: BTreeMap::new(),
                cancel_on: None,
            }
        }

        fn with_probe_exit(mut self, guest: &str, token: &str, exit: i32) -> Self {
            self.probe_exit
                .insert((guest.to_string(), token.to_string()), exit);
            self
        }

        fn recorded(&self) -> Vec<String> {
            self.commands.lock().expect("commands lock").clone()
        }
    }

    impl CommandExecutor for FakeExecutor {
        fn run<'a>(&'a self, command: String, _timeout_s: u64) -> BoxFuture<'a, GuestRun> {
            self.commands
                .lock()
                .expect("commands lock")
                .push(command.clone());
            let outcome = if command == "git status --short" {
                GuestRun::ok(0, self.status.clone())
            } else if command.contains("HEAD=%s") {
                GuestRun::ok(0, format!("HEAD={HEAD_SHA}\nBRANCH=\n"))
            } else if command.contains("/opt/windagent/base-commit") {
                GuestRun::ok(0, "2222222222222222222222222222222222222222\n")
            } else if command.contains("git diff --numstat") {
                GuestRun::ok(0, "2\t1\tsrc/a.rs\n1\t0\tsrc/b.rs\n")
            } else if command.contains("git diff --name-only") {
                GuestRun::ok(0, "src/a.rs\nsrc/b.rs\n")
            } else if command.contains("| git apply") {
                GuestRun::ok(0, "")
            } else if command.starts_with("git checkout") {
                let guest = command
                    .split_whitespace()
                    .filter_map(|token| {
                        let token = token.trim_matches('\'');
                        (!token.is_empty() && !matches!(token, "git" | "checkout" | "--quiet"))
                            .then(|| token.to_string())
                    })
                    .next_back()
                    .unwrap_or_default();
                *self.current.lock().expect("current lock") = guest.clone();
                let exit = self.checkout_exit.get(&guest).copied().unwrap_or(0);
                if exit == 0 {
                    GuestRun::ok(0, "")
                } else {
                    GuestRun::ok(exit, format!("error: pathspec '{guest}' did not match"))
                }
            } else if self
                .cancel_on
                .as_deref()
                .is_some_and(|token| command.contains(token))
            {
                GuestRun::cancelled()
            } else {
                let current = self.current.lock().expect("current lock").clone();
                let exit = self
                    .probe_exit
                    .iter()
                    .find(|((guest, token), _)| {
                        guest == &current && command.contains(token.as_str())
                    })
                    .map(|(_, exit)| *exit)
                    .unwrap_or(0);
                GuestRun::ok(exit, "probe output\n")
            };
            Box::pin(async move { outcome })
        }
    }

    fn two_candidates() -> Value {
        json!([
            {"label": "A", "git_ref": "candidate-a"},
            {"label": "B", "git_ref": "candidate-b"}
        ])
    }

    fn plan_from(args: Value, items: &[(u64, Item)]) -> SelectionPlan {
        let params: CandidateSelectParams = serde_json::from_value(args).expect("params parse");
        resolve_plan(&params, items, Path::new("/tmp/work")).expect("resolve plan")
    }

    fn base_plan(extra: Value) -> SelectionPlan {
        let mut args = json!({
            "candidates": two_candidates(),
            "probes": [
                {"id": "R1", "command": "python3 /tmp/probe_r1.py"},
                {"id": "R2", "command": "python3 /tmp/probe_r2.py"}
            ],
            "pristine": "base-ref"
        });
        if let Value::Object(map) = &mut args
            && let Value::Object(extra) = extra
        {
            map.extend(extra);
        }
        plan_from(args, &[])
    }

    fn fake_guest() -> FakeExecutor {
        FakeExecutor::new()
            .with_probe_exit("base-ref", "probe_r1", 1)
            .with_probe_exit("base-ref", "probe_r2", 0)
            .with_probe_exit("candidate-a", "probe_r1", 0)
            .with_probe_exit("candidate-a", "probe_r2", 0)
            .with_probe_exit("candidate-b", "probe_r1", 1)
            .with_probe_exit("candidate-b", "probe_r2", 0)
    }

    fn find_command(commands: &[String], needle: &str) -> usize {
        commands
            .iter()
            .position(|command| command.contains(needle))
            .unwrap_or_else(|| panic!("missing command containing `{needle}` in {commands:?}"))
    }

    fn checkout_positions(commands: &[String]) -> Vec<usize> {
        commands
            .iter()
            .enumerate()
            .filter(|(_, command)| command.starts_with("git checkout"))
            .map(|(index, _)| index)
            .collect()
    }

    #[tokio::test]
    async fn runs_matrix_in_order_and_restores_head() {
        let fake = fake_guest();
        let plan = base_plan(json!({}));
        let report = run_selection(&fake, &plan).await;

        assert!(report.fatal.is_none(), "{:?}", report.fatal);
        assert!(!report.cancelled);
        assert!(report.restored);
        assert_eq!(report.ranking.as_ref().expect("ranking").chosen, Some(0));

        let commands = fake.recorded();
        assert_eq!(commands[0], "git status --short");
        let checkout_a = find_command(&commands, "git checkout --quiet 'candidate-a'");
        let probe_a = commands[checkout_a..]
            .iter()
            .position(|command| command.contains("probe_r1"))
            .map(|offset| checkout_a + offset)
            .expect("probe on A");
        let checkout_b = find_command(&commands, "git checkout --quiet 'candidate-b'");
        let checkout_pristine = find_command(&commands, "git checkout --quiet 'base-ref'");
        let restore = commands
            .iter()
            .rposition(|command| command.contains(HEAD_SHA))
            .expect("restore checkout to original HEAD");
        assert!(
            checkout_a < probe_a && probe_a < checkout_b && checkout_b < checkout_pristine,
            "thứ tự checkout/probe sai: {commands:?}"
        );
        assert!(
            checkout_pristine < restore,
            "pristine phải trước restore: {commands:?}"
        );
        assert_eq!(
            checkout_positions(&commands).len(),
            4,
            "A, B, pristine, restore: {commands:?}"
        );

        let text = render_report(&plan, &report);
        assert!(text.contains("CANDIDATE_SELECT winner=A"), "{text}");
        assert!(
            text.contains("CANDIDATE_SELECT winner=A\nCANDIDATE_SELECT applied=\n"),
            "dòng applied phải đứng ngay sau winner và rỗng khi không apply: {text}"
        );
    }

    #[tokio::test]
    async fn restores_head_on_probe_failure() {
        let mut fake = fake_guest();
        fake.probe_exit
            .insert(("candidate-a".to_string(), "probe_r1".to_string()), 3);
        fake.probe_exit
            .insert(("candidate-b".to_string(), "probe_r1".to_string()), 0);
        let plan = base_plan(json!({}));
        let report = run_selection(&fake, &plan).await;

        assert!(!report.cancelled);
        assert!(report.restored, "notes: {:?}", report.notes);
        let commands = fake.recorded();
        // Probe hỏng không dừng ma trận: vẫn chạy pristine rồi khôi phục.
        let checkout_pristine = find_command(&commands, "git checkout --quiet 'base-ref'");
        let restore = commands
            .iter()
            .rposition(|command| command.contains(HEAD_SHA))
            .expect("restore after probe failure");
        assert!(checkout_pristine < restore, "{commands:?}");
        assert_eq!(
            report.ranking.as_ref().expect("ranking").chosen,
            Some(1),
            "A trượt probe sống sót duy nhất nên B thắng: {}",
            render_report(&plan, &report)
        );
    }

    #[tokio::test]
    async fn dirty_tree_refused() {
        let mut fake = fake_guest();
        fake.status = " M src/a.rs\n M src/b.rs\n?? scratch.txt\n".to_string();
        let plan = base_plan(json!({}));
        let report = run_selection(&fake, &plan).await;

        let fatal = report.fatal.expect("dirty tree must be refused");
        // Dòng tracked nguyên văn, không có untracked, không checkout nào.
        assert!(fatal.contains(" M src/a.rs"), "{fatal}");
        assert!(fatal.contains(" M src/b.rs"), "{fatal}");
        assert!(!fatal.contains("scratch.txt"), "{fatal}");
        assert!(report.ranking.is_none());
        let commands = fake.recorded();
        assert_eq!(commands, vec!["git status --short".to_string()]);
    }

    #[tokio::test]
    async fn apply_checks_out_winner() {
        let fake = fake_guest();
        let plan = base_plan(json!({"apply": true}));
        let report = run_selection(&fake, &plan).await;

        assert!(report.restored, "notes: {:?}", report.notes);
        assert_eq!(report.applied, vec!["src/a.rs", "src/b.rs"]);
        let commands = fake.recorded();
        let restore = commands
            .iter()
            .position(|command| command.contains(HEAD_SHA))
            .expect("restore");
        let apply = find_command(
            &commands,
            &format!("git diff --binary '{HEAD_SHA}' 'candidate-a' | git apply"),
        );
        assert!(
            restore < apply,
            "apply chỉ sau khi HEAD đã khôi phục: {commands:?}"
        );
        // 3 lần checkout ma trận + 1 lần khôi phục HEAD; apply không checkout.
        assert_eq!(checkout_positions(&commands).len(), 4, "{commands:?}");

        let text = render_report(&plan, &report);
        assert!(
            text.contains(
                "CANDIDATE_SELECT winner=A\nCANDIDATE_SELECT applied=src/a.rs,src/b.rs\n"
            ),
            "{text}"
        );
        assert!(
            text.contains("re-run every row probe"),
            "phải nhắc chạy lại probe sau apply: {text}"
        );
    }

    #[tokio::test]
    async fn restores_head_on_cancellation() {
        let mut fake = fake_guest();
        fake.cancel_on = Some("probe_r1".to_string());
        let plan = base_plan(json!({"apply": true}));
        let report = run_selection(&fake, &plan).await;

        assert!(report.cancelled);
        assert!(report.restored, "notes: {:?}", report.notes);
        assert!(report.applied.is_empty(), "hủy thì không apply");
        let commands = fake.recorded();
        let last = commands.last().expect("restore is last");
        assert!(
            last.starts_with("git checkout") && last.contains(HEAD_SHA),
            "lệnh cuối phải khôi phục HEAD gốc: {commands:?}"
        );
    }

    #[tokio::test]
    async fn capped_max_probes_is_inconclusive() {
        let fake = fake_guest();
        let plan = base_plan(json!({"max_probes": 1}));
        assert_eq!(plan.probes.len(), 1);
        assert!(plan.capped_by_max);
        let report = run_selection(&fake, &plan).await;
        assert!(report.capped);
        assert!(report.inconclusive.is_some(), "notes: {:?}", report.notes);
        let text = render_report(&plan, &report);
        assert!(text.contains("INCONCLUSIVE"), "{text}");
        assert!(report.restored);
    }

    fn todo_items() -> Vec<(u64, Item)> {
        let turn = TurnId::new("turn-1".to_string());
        let call = Item::AssistantMessage {
            item_id: ItemId::new("todo-call"),
            turn_id: turn.clone(),
            text: String::new(),
            reasoning: None,
            tool_calls: vec![PersistedToolCall {
                tool_call_id: ToolCallId::from("todo"),
                tool: "todo_write".to_string(),
                arguments: json!({"items": [
                    {"id": "R1", "text": "WHEN x THEN y", "status": "in_progress", "probe": "python3 /tmp/probe_r1.py", "kind": "spec"},
                    {"id": "R2", "text": "WHEN y THEN z", "status": "pending", "probe": "pytest -q tests/test_x.py", "kind": "regression"}
                ]})
                .to_string(),
            }],
        };
        let result = Item::ToolResult {
            item_id: ItemId::new("todo-result"),
            turn_id: turn,
            tool_call_id: ToolCallId::from("todo"),
            tool: "todo_write".to_string(),
            text: "ok".to_string(),
            is_error: false,
            content_ref: None,
            citations: None,
        };
        vec![(1, call), (2, result)]
    }

    #[tokio::test]
    async fn probes_default_from_latest_todo_write() {
        let items = todo_items();
        let facts = probes_from_items(&items).expect("probes from todo rows");
        assert_eq!(facts.len(), 2);
        assert_eq!(facts[0].id, "R1");

        let plan = plan_from(
            json!({
                "candidates": two_candidates(),
                "pristine": "base-ref"
            }),
            &items,
        );
        assert_eq!(plan.probes.len(), 1, "hàng regression tách riêng");
        assert_eq!(plan.probes[0].command, "python3 /tmp/probe_r1.py");
        assert_eq!(
            plan.regression.as_deref(),
            Some("pytest -q tests/test_x.py")
        );

        let fake = fake_guest();
        let report = run_selection(&fake, &plan).await;
        assert!(report.restored, "notes: {:?}", report.notes);
        let commands = fake.recorded();
        assert!(
            commands.iter().filter(|c| c.contains("pytest -q")).count() >= 2,
            "regression chạy trên ứng viên và pristine: {commands:?}"
        );
    }

    #[test]
    fn git_output_parsers_are_exact_about_dirty_and_numstat() {
        let lines =
            parse_status_lines(" M src/a.rs\nR  old.rs -> new.rs\n?? .windagent/x.md\nnoise\n");
        assert_eq!(lines.len(), 3);
        let dirty = tracked_dirty_lines(&lines);
        assert_eq!(dirty, vec![" M src/a.rs", "R  old.rs -> new.rs"]);

        // Chỉ untracked/.windagent thì không bẩn theo nghĩa tracked.
        let clean = tracked_dirty_lines(&parse_status_lines(
            "?? scratch.txt\n?? .windagent/review/rev-1.md\n",
        ));
        assert!(clean.is_empty(), "{clean:?}");

        let size = parse_numstat("2\t1\tsrc/a.rs\n-\t-\timg.bin\n3\t0\tsrc/b.rs\n");
        assert_eq!(size.files, 3);
        assert_eq!(size.added, 5);
        assert_eq!(size.removed, 1);
        assert!(!size.is_empty());
        assert!(parse_numstat("").is_empty());

        assert_eq!(
            parse_head_branch("HEAD=abc123\nBRANCH=main\n"),
            Some(("abc123".to_string(), "main".to_string()))
        );
        assert_eq!(
            first_commit_token("nope\n2222222222222222222222222222222222222222\n"),
            Some("2222222222222222222222222222222222222222".to_string())
        );
    }

    fn test_workspace() -> (TempDir, Arc<dyn windagent_workspace_api::Workspace>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        let profile = ProfileRoot::new(dir.path().join("profile"));
        let registry = WorkspaceRegistry::new(profile);
        let workspace = registry.open(&repo).expect("open workspace");
        (dir, workspace)
    }

    async fn test_session(
        workspace: Arc<dyn windagent_workspace_api::Workspace>,
        log_path: PathBuf,
        mode: Option<SessionMode>,
    ) -> Arc<Session> {
        Session::create(SessionParams {
            services: windagent_agent_testkit::services(),
            workspace,
            model_ref: ModelRef {
                provider_id: ProviderId::from("mock"),
                model_id: ModelId::from("mock-1"),
            },
            title: Some("test".to_string()),
            kind: SessionKind::Main,
            parent_session_id: None,
            sink: Arc::new(windagent_agent_api::sink::MemorySink::new()),
            workspace_sink: Arc::new(windagent_agent_api::sink::MemoryWorkspaceSink::new()),
            log_path: Some(log_path),
            log_dir: None,
            record_workspace_id: None,
            context_window: Some(128_000),
            max_steps: None,
            summary_model: None,
            mode,
            context: None,
        })
        .await
        .expect("create session")
    }

    fn tool_context(
        session: Arc<Session>,
        workspace: Arc<dyn windagent_workspace_api::Workspace>,
    ) -> ToolContext {
        ToolContext {
            session,
            workspace,
            turn_id: TurnId::new("turn-1".to_string()),
            tool_call_id: ToolCallId::from("call-1"),
            cancel: CancellationToken::new(),
            outside_approved: None,
            secret_approved: false,
            network_approved: false,
            bash_job_only_approved: false,
            vm: None,
        }
    }

    fn valid_args() -> Value {
        json!({
            "candidates": two_candidates(),
            "probes": [{"id": "R1", "command": "python3 /tmp/probe_r1.py"}],
            "pristine": "base-ref"
        })
    }

    #[tokio::test]
    async fn host_session_needs_vm_and_plan_mode_blocks() {
        let (dir, workspace) = test_workspace();

        let host = test_session(
            Arc::clone(&workspace),
            dir.path().join("host.jsonl"),
            Some(SessionMode::Autonomous),
        )
        .await;
        let outcome = CandidateSelect
            .execute(&tool_context(host, Arc::clone(&workspace)), valid_args())
            .await;
        assert!(outcome.is_error, "{}", outcome.text);
        assert!(
            outcome.text.contains("needs a VM session"),
            "{}",
            outcome.text
        );

        let plan_session = test_session(
            Arc::clone(&workspace),
            dir.path().join("plan.jsonl"),
            Some(SessionMode::Plan),
        )
        .await;
        let outcome = CandidateSelect
            .execute(
                &tool_context(plan_session, Arc::clone(&workspace)),
                valid_args(),
            )
            .await;
        assert!(outcome.is_error, "{}", outcome.text);
        assert!(
            outcome.text.contains("not available in Plan mode"),
            "{}",
            outcome.text
        );
        assert!(!windagent_agent::mode_gate::mode_gate_allows(
            SessionMode::Plan,
            "candidate_select",
            ToolKind::Exec,
            &valid_args(),
            &[Action::Other],
            dir.path(),
        ));
    }

    #[test]
    fn registered_for_autonomous_only_not_review() {
        use windagent_agent_api::tool::ToolProfile;

        let registry = ToolRegistry::m1();
        assert!(
            registry.get("candidate_select").is_some(),
            "phải đăng ký mặc định"
        );
        assert!(
            registry
                .filtered(ToolProfile::Autonomous)
                .get("candidate_select")
                .is_some()
        );
        assert!(
            registry
                .filtered(ToolProfile::Review)
                .get("candidate_select")
                .is_none(),
            "review là read-only, không candidate_select"
        );
        assert!(!ToolProfile::Interactive.allows("candidate_select"));
        assert!(ToolProfile::Autonomous.allows("candidate_select"));
        assert!(!ToolProfile::Review.allows("candidate_select"));
    }
}
