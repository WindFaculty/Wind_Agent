//! DeepSWE 1.1 bench runner: runs one task through the real WindAgent host
//! with the agent executing inside a G6 microVM (root-workload). Driven by
//! `tools/bench/deepswe.py`; ignored in normal test runs because it uses
//! the real provider keys, network and WHP.
//!
//! Env:
//!   DEEP_WS                  workspace (base snapshot dir, host side)
//!   DEEP_PROMPT_FILE         agent prompt file (absent = exec-only mode)
//!   DEEP_MODEL               provider/model (e.g. meta/muse-ember-1.1)
//!   DEEP_PROVIDER_BASE       custom provider base URL (registers provider)
//!   DEEP_PROVIDER_AUTH       provider auth ("bearer" reads CM WindAgentV2.Dev/<id>)
//!   DEEP_REGISTER_MODEL      present = register the model in the user catalog
//!   DEEP_FALLBACK_MODEL      provider/model used when DEEP_MODEL is rate-limited
//!                            or overloaded (routing fallback chain; the
//!                            provider must be built in, e.g. openrouter)
//!   DEEP_TIMEOUT_SECS        agent turn timeout (default 3600)
//!   DEEP_WALL_CAP_SECS       turn wall-clock cap (default 2 x DEEP_TIMEOUT_SECS)
//!   DEEP_PAUSE_ON_PROVIDER_WAIT  set 0 to disable the active-time clock (default on)
//!   DEEP_TURN_RETRIES        provider-error turn retries (default 6)
//!   DEEP_IMPORT_TIMEOUT_SECS vm/import timeout (default 900)
//!   DEEP_HOST_ENV            extra host process env, format K=V;K=V
//!                            (P5.4 passes WINDAGENT_TEMPERATURE=<t> and the
//!                            per-candidate WINDAGENT_TURN_DEADLINE_SECS here;
//!                            the host reads the temperature at session/new)
//!   DEEP_SETUP_FILE          guest setup shell script (run in /tmp/work before prompt)
//!   DEEP_SETUP_TIMEOUT_SECS  setup exec timeout (default 1800)
//!   DEEP_EVAL_FILE           guest eval shell script (run after prompt/setup)
//!   DEEP_EVAL_TIMEOUT_SECS   eval exec timeout (default 1800)
//!   DEEP_OFFLINE_AFTER_SETUP present = vm/set_network offline after setup
//!   DEEP_IMPORT              present = vm/import into workspace at the end
//!   DEEP_SETUP_SNAPSHOT_DIR  reuse a post-setup snapshot dir instead of
//!                            running setup (hash-verified; falls back to
//!                            setup on any mismatch)
//!   DEEP_SAVE_SETUP_SNAPSHOT snapshot dir to save post-setup scratch+work
//!                            (and /opt/windagent/pristine) into after setup
//!   DEEP_SNAPSHOT_ONLY       present = save snapshot, skip prompt and eval
//!   DEEP_SELECT_DIRS         P5.5 selector bundles (pathsep-separated
//!                            select/cN dirs staged by deepswe.py); unset
//!                            or <2 dirs = no selection (K=1 path)
//!   DEEP_SELECT_TIMEOUT_SECS selector total cap (default 900)
//!   DEEP_ANALYZE_SELECTION   present = analysis run (rewards are still
//!                            graded/recorded host-side, never in the VM)
//!   DEEP_VM_DATA_ROOT        VM data root (sessions live under it)
//!   DEEP_VM_RUNTIME_ROOT     nvx package root (root-workload variant)
//!   DEEP_VM_CPUS / DEEP_VM_RAM_MIB / DEEP_VM_SCRATCH_GIB / DEEP_VM_NETWORK
//!   DEEP_OUT                 output dir (windagent.json, session.jsonl, logs)

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windagent_agent_context::review_marker::{ReviewVerdict, verdict_label};
use windagent_tools_verify::selection::{
    CandidateEval, PatchSize, ProbeOutcome, ProbeOutcomeKind, ProbeRow, RegressionResult,
    rank_candidates,
};

use common::{HostProcess, ProfileFixture};
use serde_json::{Value, json};
use windagent_vm::{
    ShareSpec, VmManager, VmNetworkPreset, VmRoot, VmSpec, saved::GUEST_WORK_TARGET,
};

fn env_str(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("{key}"))
}

fn opt_file(key: &str) -> Option<String> {
    match std::env::var(key) {
        Ok(v) if !v.trim().is_empty() => {
            Some(std::fs::read_to_string(&v).unwrap_or_else(|e| panic!("read {key}={v}: {e}")))
        }
        _ => None,
    }
}

fn parse_secs(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn write_exec_outcome(out: &Path, label: &str, outcome: &windagent_vm::ExecOutcome) {
    let mut text = String::new();
    text.push_str(&format!(
        "== {label} exit={:?} timed_out={} rejected={} truncated={} elapsed_ms={} ==\n",
        outcome.exit_code,
        outcome.timed_out,
        outcome.rejected,
        outcome.truncated,
        outcome.duration.as_millis()
    ));
    text.push_str("--- stdout ---\n");
    text.push_str(&String::from_utf8_lossy(&outcome.stdout));
    text.push_str("\n--- stderr ---\n");
    text.push_str(&String::from_utf8_lossy(&outcome.stderr));
    std::fs::write(out, text).expect("write exec outcome");
}

fn write_windagent(out: &Path, result: &Value) {
    let _ = std::fs::write(
        out.join("windagent.json"),
        serde_json::to_vec_pretty(result).unwrap_or_default(),
    );
}

/// Chọn đích sao chép cho các tệp log phiên: tệp của phiên cha
/// (`<session_id>.jsonl`) thành `session.jsonl`, mọi tệp khác thành
/// `subagent-<stem>.jsonl` để log của sub-agent không ghi đè log cha.
/// Không tìm thấy tệp cha thì tệp đầu tiên (theo thứ tự đã sắp) giữ hành vi
/// cũ `session.jsonl`. Thuần theo danh sách đường dẫn để test được.
fn session_artifact_targets(files: &[PathBuf], session_id: &str) -> Vec<(PathBuf, String)> {
    let parent = files.iter().position(|path| {
        path.file_stem()
            .is_some_and(|stem| stem.to_string_lossy() == session_id)
    });
    files
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let dest = if Some(index) == parent || (parent.is_none() && index == 0) {
                "session.jsonl".to_string()
            } else {
                let stem = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "unknown".to_string());
                format!("subagent-{stem}.jsonl")
            };
            (path.clone(), dest)
        })
        .collect()
}

/// Copies the parent session `*.jsonl`, sub-agent logs and host logs into
/// `DEEP_OUT` (best effort). The parent log is selected by `session_id`;
/// sub-agent logs go to `subagent-<stem>.jsonl` instead of overwriting it.
fn copy_artifacts(profile_root: &Path, out: &Path, session_id: &str) {
    let mut files: Vec<PathBuf> = walk(&profile_root.join("data-v4").join("sessions"))
        .into_iter()
        .filter(|entry| entry.extension().is_some_and(|e| e == "jsonl"))
        .collect();
    files.sort();
    if !files.is_empty()
        && !files.iter().any(|path| {
            path.file_stem()
                .is_some_and(|stem| stem.to_string_lossy() == session_id)
        })
    {
        eprintln!(
            "deepswe: không thấy log của phiên cha {session_id}.jsonl; \
             dùng tệp log đầu tiên làm session.jsonl"
        );
    }
    for (src, dest) in session_artifact_targets(&files, session_id) {
        let _ = std::fs::copy(&src, out.join(dest));
    }
    for log in walk(&profile_root.join("logs")) {
        let _ = std::fs::copy(&log, out.join("host.log"));
    }
}

fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        text.to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "unknown panic".to_string()
    }
}

/// Parses `DEEP_HOST_ENV` (`K=V;K=V`); segments without `=` are skipped and
/// values may contain `=`.
fn parse_deep_host_env(value: Option<&str>) -> Vec<(String, String)> {
    let Some(value) = value else {
        return Vec::new();
    };
    value
        .split(';')
        .filter_map(|part| {
            let part = part.trim();
            let (key, val) = part.split_once('=')?;
            Some((key.trim().to_string(), val.to_string()))
        })
        .collect()
}

/// The active-time clock pauses on provider waits unless disabled with `0`.
fn pause_enabled(value: Option<&str>) -> bool {
    value.is_none_or(|v| v.trim() != "0")
}

/// Stall watchdog (smoke run 2026-12-16): a session whose log stopped
/// growing for `stall_secs` while its turn is still open is wedged - two
/// real-VM runs sat idle ~45 min with no session event until the active
/// deadline. `0` disables the watchdog.
fn session_stalled(idle: Duration, stall_secs: u64) -> bool {
    stall_secs > 0 && idle >= Duration::from_secs(stall_secs)
}

/// Byte length of the live session log, `0` when it is not there yet.
fn session_log_len(profile_root: &Path, session_id: &str) -> u64 {
    find_session_jsonl(profile_root, session_id)
        .and_then(|path| std::fs::metadata(path).ok())
        .map_or(0, |meta| meta.len())
}

/// Params của `session/new` cho bench (P4.5): phiên bench luôn là
/// autonomous (`SessionMode::Autonomous`, serialized `autonomous`) để
/// workflow gate chạy; mọi field còn lại giữ nguyên như cũ. Thuần theo
/// giá trị để test không cần network/VM.
#[allow(clippy::too_many_arguments)]
fn session_new_params(
    workspace_id: &str,
    provider: &str,
    model_id: &str,
    cpus: u64,
    ram_mib: u64,
    scratch_gib: u64,
    network: &str,
    runtime_root: &Path,
    data_root: &Path,
) -> Value {
    json!({
        "workspace_id": workspace_id,
        "model_ref": { "provider_id": provider, "model_id": model_id },
        "mode": "autonomous",
        "execution": "vm",
        "vm": {
            "processors": cpus,
            "ram_mib": ram_mib,
            "scratch_gib": scratch_gib,
            "root_workload": true,
            "network": network,
            "runtime_root": runtime_root.to_string_lossy(),
            "data_root": data_root.to_string_lossy(),
        },
    })
}

// ---------------------------------------------------------------------------
// P3.6: setup-once VM snapshot — pure meta/hash/disk decisions (no VM).
// Snapshot dir layout: meta.json (written last; presence = complete),
// scratch.ext4 (post-setup session scratch), work/ (post-setup work tree).
// ---------------------------------------------------------------------------

const SNAPSHOT_META_FILE: &str = "meta.json";
const SNAPSHOT_SCRATCH_FILE: &str = "scratch.ext4";
const SNAPSHOT_WORK_DIR: &str = "work";
const SNAPSHOT_VERSION: u32 = 1;
/// Cùng biên an toàn với `ensure_disk_space` của vm crate (512 MiB).
const SNAPSHOT_DISK_MARGIN_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct SnapshotMeta {
    version: u32,
    scratch_sha256: String,
    scratch_bytes: u64,
    /// SHA-256 của nội dung script setup đã tạo snapshot (None = không rõ,
    /// khi đó không so khớp).
    setup_sha256: Option<String>,
    /// Commit gốc guest ghi tại thời điểm lưu (nội dung
    /// `/opt/windagent/base-commit`), để P3.4/P5.5 đối chiếu.
    base_commit: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapshotFallback {
    MissingMeta,
    MissingScratch,
    UnsupportedVersion,
    SizeMismatch,
    HashMismatch,
    SetupMismatch,
    DiskGuard,
}

impl SnapshotFallback {
    fn reason(self) -> &'static str {
        match self {
            Self::MissingMeta => "missing-meta",
            Self::MissingScratch => "missing-scratch",
            Self::UnsupportedVersion => "unsupported-version",
            Self::SizeMismatch => "size-mismatch",
            Self::HashMismatch => "hash-mismatch",
            Self::SetupMismatch => "setup-mismatch",
            Self::DiskGuard => "disk-guard",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SnapshotReuse {
    Reuse,
    Fallback(SnapshotFallback),
}

/// Env snapshot đã lọc rỗng: không env nào đặt = không snapshot (hành vi
/// hôm nay giữ nguyên từng chữ).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct SnapshotConfig {
    reuse_dir: Option<PathBuf>,
    save_dir: Option<PathBuf>,
    only: bool,
}

fn snapshot_config(
    reuse: Option<std::ffi::OsString>,
    save: Option<std::ffi::OsString>,
    only: bool,
) -> SnapshotConfig {
    let clean =
        |value: Option<std::ffi::OsString>| value.filter(|v| !v.is_empty()).map(PathBuf::from);
    SnapshotConfig {
        reuse_dir: clean(reuse),
        save_dir: clean(save),
        only,
    }
}

fn snapshot_meta_to_bytes(meta: &SnapshotMeta) -> Option<Vec<u8>> {
    serde_json::to_vec_pretty(meta).ok()
}

fn snapshot_meta_from_bytes(bytes: &[u8]) -> Option<SnapshotMeta> {
    serde_json::from_slice(bytes).ok()
}

fn load_snapshot_meta(dir: &Path) -> Option<SnapshotMeta> {
    std::fs::read(dir.join(SNAPSHOT_META_FILE))
        .ok()
        .and_then(|bytes| snapshot_meta_from_bytes(&bytes))
}

fn sha256_hex_bytes(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Băm stream tệp lớn (scratch 6–12 GiB) theo từng khối 1 MiB.
fn sha256_file_hex(path: &Path) -> Option<String> {
    use sha2::Digest;
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buf).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Some(
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

/// Quyết định dùng lại snapshot hay chạy setup lại. Thuần: mọi đầu vào là
/// giá trị đã đọc sẵn. Hash chỉ được tính khi kích thước khớp (lỗi kích
/// thước đã đủ để loại, khỏi đọc 12 GiB vô ích). `setup_sha256` hiện tại
/// vắng mặt (phase không có file setup) thì bỏ qua so khớp setup.
fn decide_snapshot_reuse(
    meta: Option<&SnapshotMeta>,
    scratch_bytes: Option<u64>,
    scratch_sha256: Option<&str>,
    setup_sha256: Option<&str>,
    disk_ok: bool,
) -> SnapshotReuse {
    let Some(meta) = meta else {
        return SnapshotReuse::Fallback(SnapshotFallback::MissingMeta);
    };
    if meta.version != SNAPSHOT_VERSION {
        return SnapshotReuse::Fallback(SnapshotFallback::UnsupportedVersion);
    }
    let Some(bytes) = scratch_bytes else {
        return SnapshotReuse::Fallback(SnapshotFallback::MissingScratch);
    };
    if bytes != meta.scratch_bytes {
        return SnapshotReuse::Fallback(SnapshotFallback::SizeMismatch);
    }
    match scratch_sha256 {
        Some(actual) if actual == meta.scratch_sha256 => {}
        _ => return SnapshotReuse::Fallback(SnapshotFallback::HashMismatch),
    }
    if let (Some(current), Some(saved)) = (setup_sha256, meta.setup_sha256.as_deref())
        && current != saved
    {
        return SnapshotReuse::Fallback(SnapshotFallback::SetupMismatch);
    }
    if !disk_ok {
        return SnapshotReuse::Fallback(SnapshotFallback::DiskGuard);
    }
    SnapshotReuse::Reuse
}

/// Chặn dùng snapshot khi ổ không đủ cho `consumers` bản sao scratch +
/// biên an toàn. Không đo được chỗ trống (`None`) thì không chặn — giống
/// `ensure_disk_space` của vm crate.
fn snapshot_disk_ok(free_bytes: Option<u64>, scratch_bytes: u64, consumers: u64) -> bool {
    let Some(free) = free_bytes else {
        return true;
    };
    let needed = scratch_bytes
        .saturating_mul(consumers.max(1))
        .saturating_add(SNAPSHOT_DISK_MARGIN_BYTES);
    free >= needed
}

fn disk_free_for(dir: &Path) -> Option<u64> {
    let probe = dir
        .ancestors()
        .find(|p| p.exists())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    windagent_vm::disk_free_bytes(&probe)
}

/// Guest script tạo `/opt/windagent/pristine` (checkout của commit gốc,
/// nằm trên scratch nên đi theo snapshot) + ghi `/opt/windagent/base-commit`.
/// Commit gốc ưu tiên tag swe-base (prepare của python đặt), thiếu thì HEAD.
/// Worktree giữ `.git` cho các probe cần thông tin VCS; lỗi thì giải nén
/// bằng `git archive` (không `.git`, bản dự phòng cuối).
fn pristine_setup_script() -> &'static str {
    "cd /tmp/work || exit 1\n\
     base=$(git rev-parse --verify -q 'swe-base^{commit}' 2>/dev/null)\n\
     if [ -z \"$base\" ]; then base=$(git rev-parse HEAD); fi\n\
     [ -n \"$base\" ] || exit 1\n\
     mkdir -p /opt/windagent\n\
     printf '%s\\n' \"$base\" > /opt/windagent/base-commit\n\
     rm -rf /opt/windagent/pristine\n\
     git worktree prune || true\n\
     if git worktree add --detach /opt/windagent/pristine \"$base\"; then\n\
       echo PRISTINE_MODE=worktree\n\
     else\n\
       mkdir -p /opt/windagent/pristine\n\
       git archive \"$base\" | tar -x -C /opt/windagent/pristine || exit 1\n\
       echo PRISTINE_MODE=archive\n\
     fi\n\
     echo \"BASE_COMMIT=$base\"\n"
}

fn parse_base_commit(stdout: &[u8]) -> Option<String> {
    String::from_utf8_lossy(stdout)
        .lines()
        .filter_map(|line| line.trim().strip_prefix("BASE_COMMIT="))
        .next_back()
        .filter(|hash| {
            hash.len() >= 7 && hash.len() <= 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
        })
        .map(str::to_string)
}

// ---------------------------------------------------------------------------
// P5.5: bench selector — the eval-VM select phase. Pure helpers (parsers,
// classifiers, script builders) are unit-tested below without a VM;
// `select_candidates` does the guest IO and calls the pure ranking engine
// in windagent_tools_verify::selection. Probe commands run ONLY in the guest,
// per-probe cap 300 s, total cap DEEP_SELECT_TIMEOUT_SECS (default 900),
// at most 40 probe commands; exceeding the total cap falls back to
// candidate 0 (fallback=true, reason recorded). The hidden verifier is
// never read here (see --analyze-selection, handled host-side).
// ---------------------------------------------------------------------------

const SELECT_PER_PROBE_TIMEOUT_SECS: u64 = 300;
const SELECT_MAX_COMMANDS: usize = 40;

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct SelectRowMeta {
    #[serde(default)]
    id: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    probe: String,
    #[serde(default)]
    #[allow(dead_code)]
    expected: String,
    #[serde(default)]
    #[allow(dead_code)]
    status: String,
    #[serde(default)]
    masked: bool,
    #[serde(default)]
    unstageable: bool,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct SelectReviewMeta {
    #[serde(default)]
    verdict: String,
    #[serde(default)]
    open_critical: usize,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct SelectRegistryMeta {
    #[serde(default)]
    variant: Option<String>,
    #[serde(default)]
    temperature: Option<f64>,
    #[serde(default)]
    rows: Vec<SelectRowMeta>,
    #[serde(default)]
    review: Option<SelectReviewMeta>,
}

/// Một bundle ứng viên đã đọc phía host (`<run>/select/cN`).
#[derive(Debug, Clone)]
struct SelectBundle {
    patch: Vec<u8>,
    diffstat: PatchSize,
    sha256: String,
    variant: Option<String>,
    temperature: Option<f64>,
    rows: Vec<SelectRowMeta>,
    review_verdict: ReviewVerdict,
    open_critical: usize,
    /// Đường guest tuyệt đối của mọi tệp probe đã stage (để dọn giữa
    /// các lần chạy probe của các owner khác nhau).
    staged_guest_paths: Vec<String>,
}

/// Danh sách thư mục bundle từ `DEEP_SELECT_DIRS` (pathsep của host).
fn select_bundle_dirs(value: Option<&str>) -> Vec<PathBuf> {
    let Some(value) = value.filter(|v| !v.trim().is_empty()) else {
        return Vec::new();
    };
    std::env::split_paths(value)
        .filter(|path| !path.as_os_str().is_empty())
        .collect()
}

fn review_verdict_of(label: &str) -> ReviewVerdict {
    match label.trim().to_ascii_lowercase().as_str() {
        "ready" => ReviewVerdict::Ready,
        "fix-first" | "fix_first" | "with-fixes" => ReviewVerdict::FixFirst,
        "invalid" => ReviewVerdict::Invalid,
        _ => ReviewVerdict::None,
    }
}

/// Diffstat thuần từ text patch (cùng cách đếm với phía python).
fn patch_diffstat(patch: &[u8]) -> PatchSize {
    let text = String::from_utf8_lossy(patch);
    let (mut files, mut added, mut removed) = (0usize, 0usize, 0usize);
    for line in text.lines() {
        if line.starts_with("diff --git ") {
            files += 1;
        } else if line.starts_with('+') && !line.starts_with("+++") {
            added += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            removed += 1;
        }
    }
    PatchSize {
        files,
        added,
        removed,
        bytes: patch.len(),
    }
}

fn load_select_bundles(dirs: &[PathBuf]) -> Vec<SelectBundle> {
    dirs.iter()
        .map(|dir| {
            let patch = std::fs::read(dir.join("model.patch")).unwrap_or_default();
            let meta: SelectRegistryMeta = std::fs::read(dir.join("registry.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default();
            let mut staged_guest_paths = Vec::new();
            for sub in ["tmp", "var/tmp"] {
                for path in walk(&dir.join(sub)) {
                    if let Ok(rel) = path.strip_prefix(dir) {
                        staged_guest_paths.push(format!(
                            "/{}",
                            rel.components()
                                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                                .collect::<Vec<_>>()
                                .join("/")
                        ));
                    }
                }
            }
            staged_guest_paths.sort();
            let review = meta.review.clone().unwrap_or_default();
            SelectBundle {
                diffstat: patch_diffstat(&patch),
                sha256: sha256_hex_bytes(&patch),
                variant: meta.variant,
                temperature: meta.temperature,
                rows: meta.rows,
                review_verdict: review_verdict_of(&review.verdict),
                open_critical: review.open_critical,
                staged_guest_paths,
                patch,
            }
        })
        .collect()
}

fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Exit của probe nằm sau marker cuối cùng trong stdout của script bọc.
fn parse_probe_exit(stdout: &[u8]) -> Option<i64> {
    String::from_utf8_lossy(stdout)
        .lines()
        .rev()
        .find_map(|line| line.trim().strip_prefix("__PROBE_EXIT__="))
        .and_then(|value| value.trim().parse().ok())
}

/// Script chạy một probe trong guest: dọn tệp scratch đã stage của mọi
/// owner, stage tệp của owner này, nạp env của task, đặt
/// `PROBE_DIR=.bench-select/c<owner>`, đóng stdin, chạy probe trong
/// subshell và in `__PROBE_EXIT__=<n>`.
fn probe_run_script(owner: usize, probe: &str, staged_paths: &[String]) -> String {
    let mut script = String::new();
    if !staged_paths.is_empty() {
        let quoted: Vec<String> = staged_paths.iter().map(|p| sh_quote(p)).collect();
        script.push_str(&format!("rm -f {} 2>/dev/null;\n", quoted.join(" ")));
    }
    script.push_str(&format!(
        "cp -a .bench-select/c{owner}/tmp/. /tmp/ 2>/dev/null;\n\
         cp -a .bench-select/c{owner}/var/tmp/. /var/tmp/ 2>/dev/null;\n\
         [ -f /etc/profile.d/deepswe-env.sh ] && . /etc/profile.d/deepswe-env.sh;\n\
         export PROBE_DIR=.bench-select/c{owner};\n\
         exec </dev/null;\n\
         ({probe});\n\
         echo \"__PROBE_EXIT__=$?\"\n"
    ));
    script
}

/// Pristine đỏ vì lỗi môi trường (không phải assertion): lệnh/thiếu
/// tệp/module/cú pháp. Probe như vậy invalid, bị loại — không phải đỏ.
fn pristine_wrong_reason(exit: Option<i64>, output: &str) -> bool {
    if exit == Some(127) {
        return true;
    }
    let lower = output.to_ascii_lowercase();
    [
        "command not found",
        "no such file or directory",
        "modulenotfounderror",
        "importerror",
        "syntaxerror",
        "cannot find module",
        "no module named",
        "can't open file",
        "file or directory not found",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

fn classify_probe_run(
    marker: Option<i64>,
    timed_out: bool,
    rejected: bool,
    pristine_wrong: bool,
) -> ProbeOutcomeKind {
    if timed_out || rejected || marker.is_none() {
        return ProbeOutcomeKind::Invalid;
    }
    match marker {
        Some(0) => ProbeOutcomeKind::Passed,
        Some(_) if pristine_wrong => ProbeOutcomeKind::Invalid,
        Some(_) => ProbeOutcomeKind::Failed,
        None => ProbeOutcomeKind::Invalid, // unreachable: handled above
    }
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for next in chars.by_ref() {
                if next == 'm' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Tên test hỏng suy từ output regression (pytest `FAILED …`, go
/// `--- FAIL:`, jest/vitest `✕ …`). Thuần và suy giảm dần: dedup + sort.
fn failure_names(output: &str) -> Vec<String> {
    let cleaned = strip_ansi(output);
    let mut names: BTreeSet<String> = BTreeSet::new();
    for raw_line in cleaned.lines() {
        let line = raw_line.trim();
        let name = line
            .strip_prefix("FAILED ")
            .map(|rest| rest.split_whitespace().next().unwrap_or("").to_string())
            .or_else(|| {
                line.strip_prefix("--- FAIL:")
                    .map(|rest| rest.split_whitespace().next().unwrap_or("").to_string())
            })
            .or_else(|| line.strip_prefix("✕ ").map(|rest| rest.trim().to_string()))
            .or_else(|| line.strip_prefix("✖ ").map(|rest| rest.trim().to_string()));
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            names.insert(name);
            if names.len() >= 500 {
                break;
            }
        }
    }
    names.into_iter().collect()
}

/// Tên hỏng của một lần chạy regression; lệnh hỏng mà không parse được
/// tên nào vẫn là một hỏng mới (sentinel chung để trừ với pristine).
fn regression_failure_names(marker: Option<i64>, output: &str) -> Vec<String> {
    let mut names = failure_names(output);
    if marker.is_some_and(|code| code != 0) && names.is_empty() {
        names.push("<command-failed>".to_string());
    }
    names
}

struct ProbeJob {
    key: String,
    owner: usize,
    kind: String,
    probe: String,
    skip_run: bool,
}

struct SelectRunner<'a> {
    manager: &'a VmManager,
    session_id: &'a str,
    started: Instant,
    total: Duration,
    commands_run: usize,
    time_capped: bool,
    count_capped: bool,
}

struct ProbeRun {
    kind: ProbeOutcomeKind,
    marker: Option<i64>,
    output: String,
}

impl SelectRunner<'_> {
    /// Còn ngân sách chạy probe nữa không (`None` = đã chạm trần; trần
    /// thời gian đặt `time_capped`, trần số lệnh đặt `count_capped`).
    fn probe_timeout(&mut self) -> Option<Duration> {
        if self.commands_run >= SELECT_MAX_COMMANDS {
            self.count_capped = true;
            return None;
        }
        let elapsed = self.started.elapsed();
        if elapsed >= self.total {
            self.time_capped = true;
            return None;
        }
        let remaining = self.total - elapsed;
        Some(Duration::from_secs(SELECT_PER_PROBE_TIMEOUT_SECS).min(remaining))
    }

    fn exec(&self, script: &str, timeout: Duration) -> Option<windagent_vm::ExecOutcome> {
        self.manager
            .exec(self.session_id, script, "/tmp/work", timeout, &|| false)
            .ok()
    }

    fn run_probe(
        &mut self,
        owner: usize,
        probe: &str,
        staged: &[String],
        pristine: bool,
    ) -> Option<ProbeRun> {
        let timeout = self.probe_timeout()?;
        self.commands_run += 1;
        let script = probe_run_script(owner, probe, staged);
        let outcome = self.exec(&script, timeout)?;
        let marker = parse_probe_exit(&outcome.stdout);
        let output = format!(
            "{}{}",
            String::from_utf8_lossy(&outcome.stdout),
            String::from_utf8_lossy(&outcome.stderr)
        );
        let wrong = pristine && pristine_wrong_reason(marker, &output);
        Some(ProbeRun {
            kind: classify_probe_run(marker, outcome.timed_out, outcome.rejected, wrong),
            marker,
            output,
        })
    }

    fn reset_tree(&self, base: &str) -> bool {
        let script = select_reset_script(base);
        self.exec(&script, Duration::from_secs(300))
            .is_some_and(|o| o.exit_code == Some(0))
    }

    fn switch_to_candidate(&self, base: &str, index: usize) -> bool {
        if !self.reset_tree(base) {
            return false;
        }
        let script = format!("git apply --whitespace=nowarn .bench-select/c{index}/model.patch");
        self.exec(&script, Duration::from_secs(120))
            .is_some_and(|o| o.exit_code == Some(0))
    }
}

/// Tệp delta trạng thái sau setup (trước selector) so với base trong guest.
const SELECT_SETUP_DELTA: &str = "/tmp/.bench-select-setup.delta";

/// Ghi delta của cây làm việc hiện tại (sau setup, gồm tệp untracked không
/// bị ignore) so với `base` bằng index tạm, để mọi lần reset của selector
/// trả về đúng trạng thái sau setup chứ không phải base trần (setup như
/// `npm install` có thể sửa tệp tracked; patch ứng viên diff so với cây
/// sau setup).
fn select_capture_script(base: &str) -> String {
    format!(
        "export GIT_INDEX_FILE=/tmp/.bench-select-index; rm -f \"$GIT_INDEX_FILE\"; \
         git add -A >/dev/null 2>&1 && git diff --cached --binary {base} > {SELECT_SETUP_DELTA}"
    )
}

/// Reset về base, dọn untracked (giữ thư mục bench), rồi áp lại delta sau
/// setup. Exit khác 0 khi delta không áp được.
fn select_reset_script(base: &str) -> String {
    format!(
        "git reset --hard {base} >/dev/null 2>&1; \
         git clean -fd -e .bench-select -e .bench-tests -e .bench-artifacts >/dev/null 2>&1; \
         if [ -s {SELECT_SETUP_DELTA} ]; then git apply --whitespace=nowarn {SELECT_SETUP_DELTA}; fi"
    )
}

#[allow(clippy::too_many_arguments)]
fn selection_json_value(
    bundles: &[SelectBundle],
    ranking: &windagent_tools_verify::selection::Ranking,
    chosen: usize,
    fallback: bool,
    reason: Option<&str>,
    commands_run: usize,
    capped: bool,
    select_secs: f64,
    total_timeout: u64,
    analyze: bool,
    artifact_error: bool,
) -> Value {
    let candidates: Vec<Value> = ranking
        .candidates
        .iter()
        .enumerate()
        .map(|(slot, summary)| {
            let bundle = &bundles[slot];
            json!({
                "index": summary.index,
                "variant": bundle.variant,
                "temperature": bundle.temperature,
                "patch_sha256": bundle.sha256,
                "diffstat": {
                    "files": summary.patch.files,
                    "added": summary.patch.added,
                    "removed": summary.patch.removed,
                    "bytes": summary.patch.bytes,
                },
                "probes": {
                    "own_total": summary.own_total,
                    "pristine_red": summary.pristine_red,
                    "own_failed": summary.own_failed,
                    "cross_passed": summary.cross_passed,
                    "cross_failed": summary.cross_failed,
                    "agreement": summary.agreement,
                },
                "regression": {
                    "ran": summary.regression_ran,
                    "new_failures": summary.regression_new_failures,
                    "new": summary.regression_new,
                },
                "review": {
                    "verdict": verdict_label(summary.review_verdict),
                    "open_critical": summary.open_critical,
                },
                "pruned": summary.pruned,
                "prune_reason": summary.prune_reason,
                "rank": summary.rank,
            })
        })
        .collect();
    let mut value = json!({
        "chosen": chosen,
        "fallback": fallback,
        "reason": reason,
        "tie": ranking.tie,
        "budget": {
            "select_secs": select_secs,
            "timeout_secs": total_timeout,
            "commands_run": commands_run,
            "capped": capped,
            "per_probe_timeout_secs": SELECT_PER_PROBE_TIMEOUT_SECS,
            "max_commands": SELECT_MAX_COMMANDS,
        },
        "candidates": candidates,
    });
    if artifact_error {
        value["artifact_error"] = json!(true);
    }
    if analyze {
        // Chỉ khi --analyze-selection: rewards do host ghi sau (analysis),
        // selector không bao giờ tự tạo trường này.
        value["analysis_requested"] = json!(true);
    }
    value
}

/// Chạy selector trong guest: pristine filter → own gate runs →
/// regression diff → cross matrix, tất cả dưới cap thời gian/tổng lệnh;
/// xếp hạng bằng engine thuần, ghi patch thắng vào
/// `.bench-artifacts/model.patch`, reset cây về base, và viết
/// `selection.json` vào `out`. Chạm trần thời gian (hoặc không còn
/// probe sống sót/applies được) thì fallback ứng viên 0.
#[allow(clippy::too_many_arguments)]
fn select_candidates(
    manager: &VmManager,
    session_id: &str,
    bundles: &[SelectBundle],
    out: &Path,
    total_timeout_secs: u64,
    analyze: bool,
) -> Value {
    let started = Instant::now();
    let mut runner = SelectRunner {
        manager,
        session_id,
        started,
        total: Duration::from_secs(total_timeout_secs),
        commands_run: 0,
        time_capped: false,
        count_capped: false,
    };
    let staged_all: Vec<String> = bundles
        .iter()
        .flat_map(|b| b.staged_guest_paths.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let mut evals: Vec<CandidateEval> = bundles
        .iter()
        .enumerate()
        .map(|(index, bundle)| {
            let mut eval = CandidateEval {
                index,
                patch: bundle.diffstat,
                review_verdict: bundle.review_verdict,
                open_critical: bundle.open_critical,
                ..CandidateEval::default()
            };
            eval.rows = bundle
                .rows
                .iter()
                .enumerate()
                .map(|(pos, row)| {
                    ProbeRow::new(
                        index,
                        if row.id.is_empty() {
                            format!("R{}", pos + 1)
                        } else {
                            row.id.clone()
                        },
                        row.kind.clone(),
                        row.probe.clone(),
                    )
                })
                .collect();
            eval
        })
        .collect();
    let mut jobs: Vec<ProbeJob> = Vec::new();
    for (owner, bundle) in bundles.iter().enumerate() {
        for (pos, row) in bundle.rows.iter().enumerate() {
            // Key phải khớp ProbeRow::new(owner, row_id) ở CandidateEval.
            let row_id = if row.id.is_empty() {
                format!("R{}", pos + 1)
            } else {
                row.id.clone()
            };
            jobs.push(ProbeJob {
                key: format!("{owner}:{row_id}"),
                owner,
                kind: row.kind.clone(),
                probe: row.probe.clone(),
                skip_run: row.masked || row.unstageable || row.probe.trim().is_empty(),
            });
        }
    }

    let finish = |runner: &SelectRunner,
                  evals: &[CandidateEval],
                  chosen: usize,
                  fallback: bool,
                  reason: Option<&str>,
                  artifact_error: bool|
     -> Value {
        let ranking = rank_candidates(evals);
        selection_json_value(
            bundles,
            &ranking,
            chosen,
            fallback,
            reason,
            runner.commands_run,
            runner.time_capped || runner.count_capped,
            started.elapsed().as_secs_f64(),
            total_timeout_secs,
            analyze,
            artifact_error,
        )
    };

    let base = runner
        .exec(
            "base=$(git rev-parse --verify -q 'swe-base^{commit}' 2>/dev/null); \
             if [ -z \"$base\" ]; then base=$(git rev-parse HEAD); fi; \
             echo \"BASE_COMMIT=$base\"",
            Duration::from_secs(60),
        )
        .and_then(|o| parse_base_commit(&o.stdout));
    let Some(base) = base else {
        let value = finish(&runner, &evals, 0, true, Some("base-unavailable"), false);
        let _ = std::fs::write(
            out.join("selection.json"),
            serde_json::to_vec_pretty(&value).unwrap_or_default(),
        );
        eprintln!("deepswe: SELECT fallback reason=base-unavailable");
        return value;
    };
    let _ = runner.exec(
        "printf '%s\\n' '/.bench-select/' '/.bench-tests/' '/.bench-artifacts/' >> .git/info/exclude",
        Duration::from_secs(60),
    );
    let captured = runner
        .exec(&select_capture_script(&base), Duration::from_secs(300))
        .is_some_and(|o| o.exit_code == Some(0));
    if !captured {
        let value = finish(
            &runner,
            &evals,
            0,
            true,
            Some("setup-delta-unavailable"),
            false,
        );
        let _ = std::fs::write(
            out.join("selection.json"),
            serde_json::to_vec_pretty(&value).unwrap_or_default(),
        );
        eprintln!("deepswe: SELECT fallback reason=setup-delta-unavailable");
        return value;
    }

    // Kết quả theo (ứng viên chạy, key probe).
    let mut pristine_map: BTreeMap<String, ProbeOutcomeKind> = BTreeMap::new();
    let mut own_map: Vec<BTreeMap<String, ProbeOutcomeKind>> = vec![BTreeMap::new(); bundles.len()];
    let mut cross_map: Vec<BTreeMap<String, ProbeOutcomeKind>> =
        vec![BTreeMap::new(); bundles.len()];
    let mut pristine_regression: BTreeSet<String> = BTreeSet::new();
    let mut regression_names: Vec<BTreeSet<String>> = vec![BTreeSet::new(); bundles.len()];
    let mut regression_ran_on: Vec<bool> = vec![false; bundles.len()];
    let mut pristine_regression_ran = false;

    runner.reset_tree(&base);
    for job in &jobs {
        if job.skip_run {
            pristine_map.insert(job.key.clone(), ProbeOutcomeKind::Invalid);
            continue;
        }
        let Some(run) = runner.run_probe(job.owner, &job.probe, &staged_all, true) else {
            pristine_map.insert(job.key.clone(), ProbeOutcomeKind::NotRun);
            continue;
        };
        if job.kind == "regression" && run.marker.is_some() {
            pristine_regression_ran = true;
            pristine_regression.extend(regression_failure_names(run.marker, &run.output));
        }
        pristine_map.insert(job.key.clone(), run.kind);
    }
    let surviving: Vec<&ProbeJob> = jobs
        .iter()
        .filter(|job| pristine_map.get(&job.key) == Some(&ProbeOutcomeKind::Failed))
        .collect();

    let record = |cand: usize,
                  job: &ProbeJob,
                  kind: ProbeOutcomeKind,
                  own_map: &mut Vec<BTreeMap<String, ProbeOutcomeKind>>,
                  cross_map: &mut Vec<BTreeMap<String, ProbeOutcomeKind>>| {
        cross_map[cand].insert(job.key.clone(), kind);
        if job.owner == cand {
            own_map[cand].insert(job.key.clone(), kind);
        }
    };

    if !surviving.is_empty() {
        for (index, bundle) in bundles.iter().enumerate() {
            if bundle.diffstat.is_empty() {
                continue;
            }
            if !runner.switch_to_candidate(&base, index) {
                evals[index].applies = false;
                continue;
            }
            // Own surviving probes (không phải regression) của ứng viên này.
            for job in surviving
                .iter()
                .filter(|job| job.owner == index && job.kind != "regression")
            {
                let Some(run) = runner.run_probe(index, &job.probe, &staged_all, false) else {
                    continue;
                };
                record(index, job, run.kind, &mut own_map, &mut cross_map);
            }
            // Regression: mọi lệnh regression trên ứng viên này.
            for job in jobs
                .iter()
                .filter(|job| job.kind == "regression" && !job.skip_run)
            {
                let Some(run) = runner.run_probe(job.owner, &job.probe, &staged_all, false) else {
                    continue;
                };
                if run.marker.is_some() {
                    regression_ran_on[index] = true;
                    regression_names[index]
                        .extend(regression_failure_names(run.marker, &run.output));
                }
                record(index, job, run.kind, &mut own_map, &mut cross_map);
            }
            if runner.time_capped || runner.count_capped {
                break;
            }
        }
        // Cross: probe sống sót trên ứng viên không phải owner,
        // theo thứ tự probe × ứng viên để cap vẫn phủ đều.
        for job in surviving.iter().filter(|job| job.kind != "regression") {
            for cand in 0..bundles.len() {
                if cand == job.owner || !evals[cand].applies || bundles[cand].diffstat.is_empty() {
                    continue;
                }
                if runner.time_capped || runner.count_capped {
                    break;
                }
                if !runner.switch_to_candidate(&base, cand) {
                    evals[cand].applies = false;
                    continue;
                }
                let Some(run) = runner.run_probe(job.owner, &job.probe, &staged_all, false) else {
                    continue;
                };
                record(cand, job, run.kind, &mut own_map, &mut cross_map);
            }
            if runner.time_capped || runner.count_capped {
                break;
            }
        }
    }

    for (index, eval) in evals.iter_mut().enumerate() {
        eval.pristine = eval
            .rows
            .iter()
            .map(|row| {
                ProbeOutcome::new(
                    row.key.clone(),
                    pristine_map
                        .get(&row.key)
                        .copied()
                        .unwrap_or(ProbeOutcomeKind::NotRun),
                )
            })
            .collect();
        eval.own = own_map[index]
            .iter()
            .map(|(key, kind)| ProbeOutcome::new(key.clone(), *kind))
            .collect();
        eval.cross = cross_map[index]
            .iter()
            .map(|(key, kind)| ProbeOutcome::new(key.clone(), *kind))
            .collect();
        eval.regression = RegressionResult {
            ran: pristine_regression_ran && regression_ran_on[index],
            pristine_failures: pristine_regression.iter().cloned().collect(),
            candidate_failures: regression_names[index].iter().cloned().collect(),
        };
    }

    let ranking = rank_candidates(&evals);
    let (chosen, fallback, reason): (usize, bool, Option<&str>) = if runner.time_capped {
        (0, true, Some("select-timeout"))
    } else if surviving.is_empty() {
        (0, true, Some("no-surviving-probes"))
    } else {
        match ranking.chosen {
            Some(index) => (index, false, None),
            None => (0, true, Some("no-candidate-applies")),
        }
    };
    let capped = runner.time_capped || runner.count_capped;
    let value = selection_json_value(
        bundles,
        &ranking,
        chosen,
        fallback,
        reason,
        runner.commands_run,
        capped,
        started.elapsed().as_secs_f64(),
        total_timeout_secs,
        analyze,
        false,
    );
    // Trả cây về base và ghi patch thắng vào artifact của verifier.
    // Trạng thái sau setup được khôi phục trước khi verifier áp patch thắng.
    let artifact_script = format!(
        "{} && mkdir -p .bench-artifacts && \
         cp .bench-select/c{chosen}/model.patch .bench-artifacts/model.patch",
        select_reset_script(&base)
    );
    let artifact_ok = runner
        .exec(&artifact_script, Duration::from_secs(300))
        .is_some_and(|o| o.exit_code == Some(0));
    let value = if artifact_ok {
        value
    } else {
        let mut value = value;
        value["artifact_error"] = json!(true);
        value
    };
    let _ = std::fs::write(
        out.join("selection.json"),
        serde_json::to_vec_pretty(&value).unwrap_or_default(),
    );
    eprintln!(
        "deepswe: SELECT chosen={chosen} fallback={fallback} reason={reason:?} \
         commands={} capped={}",
        runner.commands_run, capped
    );
    value
}

fn parse_jsonl_lines(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

/// Provider-wait seconds over parsed session JSONL lines (records carrying
/// `type`/`payload`, or flat payloads): first-byte latency beyond 15 s on
/// every finished model call, plus for `stop_reason == "error"` calls their
/// whole duration and the gap until the next `model_call_started`.
/// `extra_secs` is the harness's own retry back-off, added verbatim.
/// All timestamps are unix milliseconds.
fn provider_wait_secs(lines: &[Value], extra_secs: f64) -> f64 {
    let mut wait = extra_secs.max(0.0);
    let mut error_ended: Option<i64> = None;
    for line in lines {
        let payload = line.get("payload").unwrap_or(line);
        let type_name = line
            .get("type")
            .and_then(Value::as_str)
            .or_else(|| payload.get("type").and_then(Value::as_str));
        match type_name {
            Some("model_call_finished") => {
                if let Some(first_byte_ms) = payload.get("first_byte_ms").and_then(Value::as_u64) {
                    wait += first_byte_ms.saturating_sub(15_000) as f64 / 1000.0;
                }
                if payload.get("stop_reason").and_then(Value::as_str) == Some("error")
                    && let (Some(started), Some(ended)) = (
                        payload.get("started").and_then(Value::as_i64),
                        payload.get("ended").and_then(Value::as_i64),
                    )
                {
                    wait += (ended - started).max(0) as f64 / 1000.0;
                    error_ended = Some(ended);
                }
            }
            Some("model_call_started") => {
                if let Some(ended) = error_ended.take()
                    && let Some(ts) = line
                        .get("ts")
                        .and_then(Value::as_i64)
                        .or_else(|| payload.get("ts").and_then(Value::as_i64))
                        .or_else(|| payload.get("started").and_then(Value::as_i64))
                {
                    wait += (ts - ended).max(0) as f64 / 1000.0;
                }
            }
            _ => {}
        }
    }
    wait
}

fn find_session_jsonl(profile_root: &Path, session_id: &str) -> Option<PathBuf> {
    let wanted = format!("{session_id}.jsonl");
    let candidates: Vec<PathBuf> = walk(&profile_root.join("data-v4").join("sessions"))
        .into_iter()
        .filter(|path| path.extension().is_some_and(|e| e == "jsonl"))
        .collect();
    candidates
        .iter()
        .find(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy() == wanted)
        })
        .cloned()
        .or_else(|| candidates.into_iter().next())
}

fn provider_wait_from_disk(profile_root: &Path, session_id: &str, retry_backoff_secs: f64) -> f64 {
    let Some(path) = find_session_jsonl(profile_root, session_id) else {
        return retry_backoff_secs;
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return retry_backoff_secs;
    };
    let text = String::from_utf8_lossy(&bytes);
    // The harness back-off sleep already lies inside the gap between the
    // failed call's end and the next model_call_started, which
    // provider_wait_secs counts; adding it again would double-count it.
    // Only a back-off still in progress (no next call yet) is missing; use
    // the larger of the two so that case is still covered.
    let from_log = provider_wait_secs(&parse_jsonl_lines(&text), 0.0);
    from_log.max(retry_backoff_secs)
}

#[derive(Debug, PartialEq)]
enum TurnFailure {
    Provider,
    MaxSteps,
    Other,
}

fn classify_turn_failure(error_text: &str) -> TurnFailure {
    if error_text.contains("Provider trả lỗi") {
        TurnFailure::Provider
    } else if error_text.contains("vượt quá số bước tối đa") {
        TurnFailure::MaxSteps
    } else {
        TurnFailure::Other
    }
}

/// Back-off before provider-error retry `retry_index` (0-based):
/// 60, 120, 240, 480, 600, 600, then 600 s.
fn provider_backoff_secs(retry_index: u32) -> u64 {
    const TABLE: [u64; 6] = [60, 120, 240, 480, 600, 600];
    TABLE[(retry_index.min(5)) as usize]
}

fn turn_failure_text(state: &Value) -> String {
    match state.get("error") {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => state.to_string(),
    }
}

#[test]
#[ignore = "uses real Credential Manager keys, network and WHP (DeepSWE bench)"]
fn deepswe_bench_one() {
    let workspace = env_str("DEEP_WS");
    let model = env_str("DEEP_MODEL");
    let (provider, model_id) = model.split_once('/').expect("provider/model");
    let timeout = parse_secs("DEEP_TIMEOUT_SECS", 3600);
    let setup_timeout = parse_secs("DEEP_SETUP_TIMEOUT_SECS", 1800);
    let eval_timeout = parse_secs("DEEP_EVAL_TIMEOUT_SECS", 1800);
    let out = PathBuf::from(env_str("DEEP_OUT"));
    std::fs::create_dir_all(&out).expect("out dir");
    let data_root = PathBuf::from(env_str("DEEP_VM_DATA_ROOT"));
    let runtime_root = PathBuf::from(env_str("DEEP_VM_RUNTIME_ROOT"));
    let cpus: u64 = std::env::var("DEEP_VM_CPUS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let ram_mib: u64 = std::env::var("DEEP_VM_RAM_MIB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8192);
    let scratch_gib: u64 = std::env::var("DEEP_VM_SCRATCH_GIB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20);
    let network = std::env::var("DEEP_VM_NETWORK").unwrap_or_else(|_| "default".to_string());
    let offline_after_setup = std::env::var_os("DEEP_OFFLINE_AFTER_SETUP").is_some();
    let do_import = std::env::var_os("DEEP_IMPORT").is_some();
    let started_all = Instant::now();
    let prompt_present = std::env::var_os("DEEP_PROMPT_FILE").is_some();
    let pause_on = pause_enabled(std::env::var("DEEP_PAUSE_ON_PROVIDER_WAIT").ok().as_deref());
    let wall_cap_secs = parse_secs("DEEP_WALL_CAP_SECS", timeout.saturating_mul(2));
    let turn_retries_max = parse_secs("DEEP_TURN_RETRIES", 6);
    // Above the gateway retry budgets (600 s / 900 s) and any single
    // run_command, so only a wedged session trips it.
    let stall_secs = parse_secs("DEEP_STALL_SECS", 1200);
    let host_env = parse_deep_host_env(std::env::var("DEEP_HOST_ENV").ok().as_deref());
    let select_timeout_secs = parse_secs("DEEP_SELECT_TIMEOUT_SECS", 900);
    let analyze_selection = std::env::var_os("DEEP_ANALYZE_SELECTION")
        .is_some_and(|value| !value.is_empty() && value != "0");
    let select_dirs = select_bundle_dirs(std::env::var("DEEP_SELECT_DIRS").ok().as_deref());
    let snapshot_cfg = snapshot_config(
        std::env::var_os("DEEP_SETUP_SNAPSHOT_DIR"),
        std::env::var_os("DEEP_SAVE_SETUP_SNAPSHOT"),
        std::env::var_os("DEEP_SNAPSHOT_ONLY").is_some(),
    );

    let profile = ProfileFixture::new();
    let catalog = profile.root().join("catalog");
    std::fs::create_dir_all(&catalog).expect("catalog dir");
    let register = std::env::var_os("DEEP_REGISTER_MODEL").is_some();
    let mut user_catalog = json!({ "models": [{
        "provider_id": provider, "model_id": model_id, "display_name": model_id,
        "context_window": 1_048_576, "max_output_tokens": 32_768,
        "supports_tools": true, "supports_reasoning": true,
    }]});
    let fallback = std::env::var("DEEP_FALLBACK_MODEL")
        .ok()
        .filter(|value| !value.trim().is_empty());
    let fallback_ref = fallback.as_deref().map(|value| {
        let (fb_provider, fb_model) = value.split_once('/').expect("fallback provider/model");
        json!({ "provider_id": fb_provider, "model_id": fb_model })
    });
    if let Some(reference) = &fallback_ref {
        user_catalog["models"]
            .as_array_mut()
            .expect("models")
            .push(json!({
                "provider_id": reference["provider_id"], "model_id": reference["model_id"],
                "display_name": reference["model_id"],
                "context_window": 1_048_576, "max_output_tokens": 32_768,
                "supports_tools": true, "supports_reasoning": true,
            }));
    }
    if let Ok(base_url) = std::env::var("DEEP_PROVIDER_BASE") {
        let auth = std::env::var("DEEP_PROVIDER_AUTH").unwrap_or_else(|_| "none".to_string());
        user_catalog["providers"] = json!([{
            "id": provider, "name": provider, "protocol": "openai_chat",
            "base_url": base_url, "auth": auth,
        }]);
    }
    if register {
        std::fs::write(catalog.join("models.user.json"), user_catalog.to_string())
            .expect("user catalog");
    }

    let mut result = json!({ "model": model, "phases": {} });
    write_windagent(&out, &result);
    // The phase sequence runs inside catch_unwind so a panic in any phase
    // still copies session/host artifacts and writes windagent.json below;
    // `profile` (temp dir) lives outside the closure so it outlives the copy.
    let mut run_body = || {
        let mut host_extra: Vec<(&str, String)> = vec![
            (
                "WINDAGENT_VM_DATA_ROOT",
                data_root.to_string_lossy().into_owned(),
            ),
            (
                "WINDAGENT_NVX_RUNTIME_ROOT",
                runtime_root.to_string_lossy().into_owned(),
            ),
        ];
        for (key, value) in &host_env {
            host_extra.push((key.as_str(), value.clone()));
        }
        let mut host = HostProcess::spawn_with_env_and_stderr(
            &profile,
            false,
            &host_extra,
            Some(&out.join("host.stderr.log")),
        );
        host.initialize();
        {
            // Paid models are off until listed in `enabled_paid_models`; the
            // benchmark model is opted in explicitly (the `:free` fallback
            // needs no opt-in).
            let current = host.request("settings/get", json!({}));
            let mut settings = current["result"]["settings"].clone();
            let preferred = json!({ "provider_id": provider, "model_id": model_id });
            let mut paid = settings["enabled_paid_models"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if !paid.contains(&preferred) {
                paid.push(preferred);
            }
            settings["enabled_paid_models"] = Value::Array(paid);
            let updated = host.request("settings/update", json!({ "settings": settings }));
            assert!(
                updated.get("error").is_none(),
                "settings/update enabled_paid_models failed: {updated}"
            );
        }
        if let Some(reference) = &fallback_ref {
            // Preferred model first; the fallback takes calls while the
            // preferred one is rate-limited/overloaded or its breaker is open.
            let current = host.request("settings/get", json!({}));
            let mut settings = current["result"]["settings"].clone();
            settings["routing"] = json!({
                "free_first": false,
                "fallback_chain": [
                    { "provider_id": provider, "model_id": model_id },
                    reference,
                ],
                "breaker": { "failures": 3, "window_s": 60, "cooldown_s": 90 },
            });
            let updated = host.request("settings/update", json!({ "settings": settings }));
            assert!(
                updated.get("error").is_none(),
                "settings/update routing failed: {updated}"
            );
            result["fallback_model"] = json!(fallback);
        }
        let workspace_id = host.open_workspace(Path::new(&workspace));
        let created = host.request(
            "session/new",
            session_new_params(
                &workspace_id,
                provider,
                model_id,
                cpus,
                ram_mib,
                scratch_gib,
                &network,
                &runtime_root,
                &data_root,
            ),
        );
        assert!(
            created.get("error").is_none(),
            "session/new (execution=vm) failed: {created}"
        );
        let session_id = created["result"]["session_id"]
            .as_str()
            .expect("session id")
            .to_string();
        result["session_id"] = json!(session_id);
        write_windagent(&out, &result);
        eprintln!("deepswe: session {session_id} created, waiting for VM running");

        let manager = VmManager::new(VmRoot::with_runtime_root(
            data_root.clone(),
            runtime_root.clone(),
        ));

        // Boot the VM deterministically now, mirroring runtime-host's
        // ensure_running (secure dirs -> stage workspace into work\ ->
        // manifest -> ensure_vm), so direct manager.exec setup can run before
        // the agent's first turn. The host's lazy ensure will find it running.
        // P3.6: quyết định snapshot dùng lại (hash scratch + script setup +
        // chỗ trống) trước khi boot; hỏng thì log SETUP_SNAPSHOT_INVALID
        // và chạy setup như thường.
        // Chỉ đọc script setup khi snapshot bật: không env snapshot thì
        // đường mặc định giữ nguyên từng chữ như cũ.
        let setup_script_hash =
            if snapshot_cfg.reuse_dir.is_some() || snapshot_cfg.save_dir.is_some() {
                opt_file("DEEP_SETUP_FILE").map(|script| sha256_hex_bytes(script.as_bytes()))
            } else {
                None
            };
        let mut snapshot_reuse_dir: Option<PathBuf> = None;
        if let Some(dir) = &snapshot_cfg.reuse_dir {
            let meta = load_snapshot_meta(dir);
            let scratch_path = dir.join(SNAPSHOT_SCRATCH_FILE);
            let scratch_bytes = std::fs::metadata(&scratch_path).ok().map(|m| m.len());
            // Chỉ băm khi kích thước khớp meta (lỗi kích thước đã đủ loại).
            let scratch_hash = match (&meta, scratch_bytes) {
                (Some(meta), Some(bytes)) if bytes == meta.scratch_bytes => {
                    sha256_file_hex(&scratch_path)
                }
                _ => None,
            };
            let expected_bytes = meta
                .as_ref()
                .map(|meta| meta.scratch_bytes)
                .unwrap_or_else(|| scratch_bytes.unwrap_or(0));
            let disk_ok = snapshot_disk_ok(disk_free_for(&data_root), expected_bytes, 1);
            match decide_snapshot_reuse(
                meta.as_ref(),
                scratch_bytes,
                scratch_hash.as_deref(),
                setup_script_hash.as_deref(),
                disk_ok,
            ) {
                SnapshotReuse::Reuse => {
                    eprintln!("deepswe: SETUP_SNAPSHOT_REUSED {}", dir.display());
                    result["phases"]["setup_snapshot"] = json!({
                        "reused": true, "dir": dir.to_string_lossy(),
                    });
                    snapshot_reuse_dir = Some(dir.clone());
                }
                SnapshotReuse::Fallback(reason) => {
                    eprintln!(
                        "SETUP_SNAPSHOT_INVALID reason={} dir={}",
                        reason.reason(),
                        dir.display()
                    );
                    result["phases"]["setup_snapshot"] = json!({
                        "reused": false, "invalid": reason.reason(),
                        "fallback": "setup", "dir": dir.to_string_lossy(),
                    });
                }
            }
        }
        let snapshot_reuse = snapshot_reuse_dir.is_some();
        // Snapshot đã dùng lại thì bất biến: không ghi đè trong lần chạy này.
        let snapshot_save_dir = if snapshot_reuse {
            None
        } else {
            snapshot_cfg.save_dir.clone()
        };
        write_windagent(&out, &result);

        let spec = VmSpec {
            processors: cpus.min(u64::from(u32::MAX)) as u32,
            memory_mib: ram_mib,
            scratch_gib,
            root_workload: true,
            network: VmNetworkPreset::parse(&network).unwrap_or_default(),
            // Snapshot thắng template thường: scratch của nó đã chứa
            // toolchain sau setup và /opt/windagent/pristine.
            scratch_template: match &snapshot_reuse_dir {
                Some(dir) => Some(dir.join(SNAPSHOT_SCRATCH_FILE)),
                None => std::env::var_os("DEEP_VM_SCRATCH_TEMPLATE").map(PathBuf::from),
            },
            ..VmSpec::default()
        };
        let shares = vec![ShareSpec::new(
            manager
                .paths(&session_id)
                .expect("session paths")
                .work_dir(),
            GUEST_WORK_TARGET,
        )];
        let mut vm_status = Value::Null;
        {
            let paths = manager.paths(&session_id).expect("session paths");
            paths.create_dirs().expect("create session dirs");
            if let Some(dir) = &snapshot_reuse_dir {
                // Gieo cây work sau setup; manifest vẫn neo theo workspace gốc
                // (base checkout) để hợp nhất host→guest không hoàn lại các
                // thay đổi do setup tạo trong cây đã gieo.
                copy_tree(&dir.join(SNAPSHOT_WORK_DIR), &paths.work_dir());
                // Phase eval đặt thêm thư mục staging vào eval workspace mà
                // snapshot (lưu trước eval) không có: phủ đúng hai thư mục đó.
                for extra in [".bench-tests", ".bench-artifacts", ".bench-select"] {
                    let src = Path::new(&workspace).join(extra);
                    if src.is_dir() {
                        copy_tree(&src, &paths.work_dir().join(extra));
                    }
                }
            } else {
                copy_tree(Path::new(&workspace), &paths.work_dir());
            }
            manager
                .stage_manifest(&session_id, Path::new(&workspace))
                .expect("stage manifest");
            let st = manager
                .ensure_vm(&session_id, &spec, &shares)
                .expect("ensure_vm (boot root-workload VM)");
            eprintln!(
                "deepswe: VM ensured state={} pid={:?}",
                st.state.as_str(),
                st.pid
            );
        }

        // Poll vm/status until running (bounded).
        let poll_deadline = Instant::now() + Duration::from_secs(240);
        while Instant::now() < poll_deadline {
            let st = host
                .request_with_timeout(
                    "vm/status",
                    json!({ "session_id": session_id }),
                    Duration::from_secs(60),
                )
                .unwrap_or(Value::Null);
            vm_status = st.clone();
            if st["result"]["state"].as_str() == Some("running") {
                break;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        eprintln!("deepswe: vm status after poll: {vm_status}");
        result["vm_status_after_create"] = vm_status;
        write_windagent(&out, &result);

        // Stage workspace into the guest sandbox workdir before direct execs.
        match manager.sync_work_to_guest(&session_id) {
            Ok(o) => {
                result["phases"]["sync_work_to_guest"] = json!({
                    "exit": o.exit_code, "timed_out": o.timed_out,
                    "elapsed_ms": o.duration.as_millis(),
                });
            }
            Err(e) => {
                result["phases"]["sync_work_to_guest"] = json!({ "error": e.to_string() });
            }
        }
        write_windagent(&out, &result);

        let mut aborted = false;
        let mut setup_tree: Option<String> = None;
        if snapshot_reuse {
            // Snapshot đã chứa cây sau setup; bỏ qua exec setup.
            let snapshot_dir_value = snapshot_reuse_dir
                .as_ref()
                .map(|dir| dir.to_string_lossy().into_owned());
            result["phases"]["setup"] = json!({
                "reused": true, "snapshot_dir": snapshot_dir_value,
            });
        } else if let Some(script) = opt_file("DEEP_SETUP_FILE") {
            let t0 = Instant::now();
            match manager.exec(
                &session_id,
                &script,
                "/tmp/work",
                Duration::from_secs(setup_timeout),
                &|| false,
            ) {
                Ok(o) => {
                    write_exec_outcome(&out.join("setup.out"), "setup", &o);
                    result["phases"]["setup"] = json!({
                        "exit": o.exit_code, "timed_out": o.timed_out,
                        "rejected": o.rejected, "truncated": o.truncated,
                        "elapsed_secs": t0.elapsed().as_secs_f64(),
                    });
                    if o.exit_code != Some(0) {
                        aborted = true;
                    }
                }
                Err(e) => {
                    result["phases"]["setup"] = json!({ "error": e.to_string() });
                    aborted = true;
                }
            }
        }
        result["aborted_after_setup"] = json!(aborted);
        write_windagent(&out, &result);

        // Baseline for the guest patch: the post-setup git tree, captured before
        // the prompt so the later diff holds only the agent's changes.
        // Snapshot-only runs (không prompt) cũng phải chụp cây này: snapshot
        // chỉ được lưu khi capture thành công.
        if !aborted && (prompt_present || snapshot_save_dir.is_some()) {
            match manager.exec(
                &session_id,
                "export GIT_INDEX_FILE=/tmp/.bench-setup-index; rm -f \"$GIT_INDEX_FILE\"; git add -A >/dev/null 2>&1; git write-tree",
                "/tmp/work",
                Duration::from_secs(300),
                &|| false,
            ) {
                Ok(o) => {
                    let stdout = String::from_utf8_lossy(&o.stdout);
                    let tree = stdout
                        .split_whitespace()
                        .last()
                        .filter(|t| t.len() >= 7 && t.bytes().all(|b| b.is_ascii_hexdigit()))
                        .map(str::to_string);
                    result["phases"]["setup_tree"] = json!({
                        "tree": tree.clone(),
                        "exit": o.exit_code,
                        "timed_out": o.timed_out,
                        "truncated": o.truncated,
                    });
                    setup_tree = tree;
                }
                Err(e) => {
                    result["phases"]["setup_tree"] = json!({ "error": e.to_string() });
                }
            }
            write_windagent(&out, &result);
        }

        if !aborted && offline_after_setup {
            // Reboot into the offline preset via the manager (same scratch and
            // work share; overlay-upper contents persist). The vm/set_network
            // RPC proved unreliable here (internal error, VM left stopped).
            let stopped = manager.stop(&session_id, Duration::from_secs(120));
            result["phases"]["offline_stop"] = json!({
                "ok": stopped.is_ok(),
                "error": stopped.err().map(|e| e.to_string()),
            });
            let mut offline_spec = spec.clone();
            offline_spec.network = VmNetworkPreset::Offline;
            std::thread::sleep(Duration::from_secs(3));
            // The stopped VM leaves reserved output files (openvmm.log,
            // outcome.json, ...) in vm\ with the old process's ACLs; nvx
            // reserves them create-new on spawn, so clear vm\ files first.
            let vm_dir = manager.paths(&session_id).map(|p| p.vm_dir()).ok();
            let clear_vm_dir = |vm_dir: &Option<PathBuf>| {
                if let Some(dir) = vm_dir
                    && let Ok(entries) = std::fs::read_dir(dir)
                {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if p.is_file() {
                            let _ = std::fs::remove_file(&p);
                        }
                    }
                }
            };
            clear_vm_dir(&vm_dir);
            let mut boot_attempt = manager.ensure_vm(&session_id, &offline_spec, &shares);
            for attempt in 2..=6u32 {
                if boot_attempt.is_ok() {
                    break;
                }
                clear_vm_dir(&vm_dir);
                eprintln!("deepswe: offline boot attempt {attempt} failed, retrying after pause");
                std::thread::sleep(Duration::from_secs(5));
                boot_attempt = manager.ensure_vm(&session_id, &offline_spec, &shares);
            }
            match boot_attempt {
                Ok(st) => {
                    result["phases"]["offline_boot"] = json!({
                        "state": st.state.as_str(), "pid": st.pid,
                    });
                    // node_modules installed during setup lives in /tmp/work and
                    // is excluded from work-share sync, so a reboot loses it;
                    // TS setup scripts archive every node_modules dir into one
                    // tar under /work/.windagent-cache (older ones copied the
                    // top-level dir to /work) — restore it here.
                    match manager.exec(
                        &session_id,
                        "if [ -f /work/.windagent-cache/node_modules.tar ]; then \
                         tar -xf /work/.windagent-cache/node_modules.tar -C /tmp/work; \
                         else cp -a /work/node_modules /tmp/work/ 2>/dev/null || true; fi",
                        "/tmp/work",
                        Duration::from_secs(600),
                        &|| false,
                    ) {
                        Ok(o) => {
                            result["phases"]["restore_node_modules"] = json!({
                                "exit": o.exit_code, "timed_out": o.timed_out,
                            });
                        }
                        Err(e) => {
                            result["phases"]["restore_node_modules"] =
                                json!({ "error": e.to_string() });
                        }
                    }
                }
                Err(e) => {
                    result["phases"]["offline_boot"] = json!({ "error": e.to_string() });
                    aborted = true;
                    result["aborted_after_offline"] = json!(true);
                }
            }
        }

        // P3.6: lưu snapshot sau setup (+ cây setup đã chụp) — gồm pristine
        // trên scratch; lỗi bất kỳ bước nào thì ghi phase và chạy tiếp như
        // thường (không có meta.json thì lần sau tự fallback setup).
        if !aborted && let Some(save_dir) = &snapshot_save_dir {
            let mut save_phase = json!({ "dir": save_dir.to_string_lossy() });
            let paths = manager.paths(&session_id).expect("session paths");
            let scratch_src = paths.scratch_img();
            let scratch_bytes = std::fs::metadata(&scratch_src).ok().map(|m| m.len());
            let disk_ok = snapshot_disk_ok(disk_free_for(save_dir), scratch_bytes.unwrap_or(0), 1);
            let mut vm_stopped = false;
            if setup_tree.is_none() {
                save_phase["error"] = json!("setup_tree_missing");
            } else if !disk_ok {
                save_phase["error"] = json!("disk_guard");
            } else {
                match manager.exec(
                    &session_id,
                    pristine_setup_script(),
                    "/tmp/work",
                    Duration::from_secs(600),
                    &|| false,
                ) {
                    Ok(o) if o.exit_code == Some(0) => {
                        save_phase["pristine_exit"] = json!(o.exit_code);
                        save_phase["base_commit"] = json!(parse_base_commit(&o.stdout));
                        match manager.sync_guest_to_work(&session_id) {
                            Ok(sync) if sync.exit_code == Some(0) => {
                                save_phase["sync_guest_to_work_exit"] = json!(sync.exit_code);
                                // Dừng êm mới flush scratch; chép hỏng giữa
                                // chừng cũng không sao vì meta ghi sau cùng.
                                match manager.stop(&session_id, Duration::from_secs(120)) {
                                    Ok(_) => {
                                        vm_stopped = true;
                                        let _ = std::fs::create_dir_all(save_dir);
                                        let _ =
                                            std::fs::remove_file(save_dir.join(SNAPSHOT_META_FILE));
                                        let scratch_dst = save_dir.join(SNAPSHOT_SCRATCH_FILE);
                                        match std::fs::copy(&scratch_src, &scratch_dst) {
                                            Ok(_) => {
                                                // copy_tree bỏ qua node_modules/target:
                                                // sync_guest_to_work cũng đã loại chúng
                                                // khỏi work\ phía host.
                                                copy_tree(
                                                    &paths.work_dir(),
                                                    &save_dir.join(SNAPSHOT_WORK_DIR),
                                                );
                                                let bytes = std::fs::metadata(&scratch_dst)
                                                    .ok()
                                                    .map(|m| m.len())
                                                    .unwrap_or(0);
                                                // Băm bản chép tại đích: cả việc
                                                // chép lẫn nội dung đều được kiểm.
                                                let hash = sha256_file_hex(&scratch_dst)
                                                    .unwrap_or_default();
                                                let meta = SnapshotMeta {
                                                    version: SNAPSHOT_VERSION,
                                                    scratch_sha256: hash,
                                                    scratch_bytes: bytes,
                                                    setup_sha256: setup_script_hash.clone(),
                                                    base_commit: parse_base_commit(&o.stdout),
                                                };
                                                let written = snapshot_meta_to_bytes(&meta)
                                                    .and_then(|bytes| {
                                                        std::fs::write(
                                                            save_dir.join(SNAPSHOT_META_FILE),
                                                            bytes,
                                                        )
                                                        .ok()
                                                    });
                                                match written {
                                                    Some(()) => {
                                                        save_phase["saved"] = json!(true);
                                                        save_phase["scratch_bytes"] = json!(bytes);
                                                    }
                                                    None => {
                                                        save_phase["error"] =
                                                            json!("meta_write_failed")
                                                    }
                                                }
                                            }
                                            Err(e) => {
                                                save_phase["error"] =
                                                    json!(format!("scratch_copy_failed: {e}"))
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        save_phase["error"] = json!(format!("stop_failed: {e}"))
                                    }
                                }
                            }
                            Ok(sync) => {
                                save_phase["error"] =
                                    json!(format!("sync_guest_to_work_exit={:?}", sync.exit_code))
                            }
                            Err(e) => {
                                save_phase["error"] =
                                    json!(format!("sync_guest_to_work_failed: {e}"))
                            }
                        }
                    }
                    Ok(o) => {
                        save_phase["error"] = json!(format!("pristine_exit={:?}", o.exit_code))
                    }
                    Err(e) => save_phase["error"] = json!(format!("pristine_failed: {e}")),
                }
            }
            let saved = save_phase["saved"].as_bool() == Some(true);
            result["phases"]["setup_snapshot_save"] = save_phase;
            write_windagent(&out, &result);
            if (saved || vm_stopped) && !snapshot_cfg.only {
                // VM đã dừng để flush scratch; boot lại đúng preset mạng
                // hiện tại cho agent (cùng nhịp dọn vm\ như khối offline).
                let mut reboot_spec = spec.clone();
                if offline_after_setup {
                    reboot_spec.network = VmNetworkPreset::Offline;
                }
                let vm_dir = manager.paths(&session_id).map(|p| p.vm_dir()).ok();
                let clear_vm_dir = |vm_dir: &Option<PathBuf>| {
                    if let Some(dir) = vm_dir
                        && let Ok(entries) = std::fs::read_dir(dir)
                    {
                        for entry in entries.flatten() {
                            let p = entry.path();
                            if p.is_file() {
                                let _ = std::fs::remove_file(&p);
                            }
                        }
                    }
                };
                clear_vm_dir(&vm_dir);
                let mut boot_attempt = manager.ensure_vm(&session_id, &reboot_spec, &shares);
                for attempt in 2..=6u32 {
                    if boot_attempt.is_ok() {
                        break;
                    }
                    clear_vm_dir(&vm_dir);
                    eprintln!(
                        "deepswe: snapshot reboot attempt {attempt} failed, retrying after pause"
                    );
                    std::thread::sleep(Duration::from_secs(5));
                    boot_attempt = manager.ensure_vm(&session_id, &reboot_spec, &shares);
                }
                match boot_attempt {
                    Ok(st) => {
                        result["phases"]["snapshot_reboot"] =
                            json!({ "state": st.state.as_str(), "pid": st.pid });
                    }
                    Err(e) => {
                        result["phases"]["snapshot_reboot"] = json!({ "error": e.to_string() });
                        aborted = true;
                        result["aborted_after_snapshot_save"] = json!(true);
                    }
                }
                write_windagent(&out, &result);
            }
        }

        let mut permissions = 0u32;
        let mut turn_state = Value::Null;
        let mut agent_elapsed = 0.0f64;
        if !aborted
            && !snapshot_cfg.only
            && let Some(prompt) = opt_file("DEEP_PROMPT_FILE")
        {
            let started = Instant::now();
            let wall_cap_deadline = started + Duration::from_secs(wall_cap_secs);
            // Retry failed turns with a continuation prompt inside the same
            // session; workspace state persists across turns. Provider errors
            // retry with a growing back-off, max-steps failures at most 4 times,
            // anything else never (see classify_turn_failure).
            let mut state = Value::String("timeout".into());
            let mut attempt = 0u32;
            let mut provider_retries = 0u32;
            let mut maxstep_retries = 0u32;
            let mut turn_failures: Vec<String> = Vec::new();
            let mut retry_backoff_secs = 0.0f64;
            let mut timeout_reason: Option<&'static str> = None;
            'attempts: loop {
                attempt += 1;
                let text = if attempt == 1 {
                    prompt.clone()
                } else {
                    "Your previous turn was interrupted. \
                     First run `git status` and `git diff --stat` to see what is \
                     already done, and do not re-read files you already studied \
                     unless needed. Then continue implementing, run the tests \
                     and commit. \
                     When you are done, reply with a one-paragraph summary of the change."
                        .to_string()
                };
                let turn_id = host.prompt(&session_id, &text);
                let mut last_copy = Instant::now();
                let mut last_log_len = session_log_len(profile.root(), &session_id);
                let mut last_activity = Instant::now();
                // Wait in ~15 s slices so the active-time clock can re-read
                // provider waits from the live session log and extend the
                // deadline (never past the wall cap); artifacts are copied
                // every 60 s while waiting.
                'wait: loop {
                    let wait_secs = if pause_on {
                        provider_wait_from_disk(profile.root(), &session_id, retry_backoff_secs)
                    } else {
                        0.0
                    };
                    let active_deadline = started
                        + Duration::from_secs(timeout)
                        + Duration::from_secs_f64(wait_secs.clamp(0.0, 86_400.0));
                    let deadline = active_deadline.min(wall_cap_deadline);
                    let now = Instant::now();
                    if now >= deadline {
                        timeout_reason = Some(if wall_cap_deadline <= active_deadline {
                            "wall_cap"
                        } else {
                            "active_limit"
                        });
                        break 'wait;
                    }
                    let log_len = session_log_len(profile.root(), &session_id);
                    if log_len != last_log_len {
                        last_log_len = log_len;
                        last_activity = now;
                    }
                    if session_stalled(last_activity.elapsed(), stall_secs) {
                        eprintln!(
                            "deepswe: session log idle for {stall_secs}s with the turn still open; \
                             cancelling it as stalled"
                        );
                        timeout_reason = Some("stalled");
                        break 'wait;
                    }
                    let slice = Duration::from_secs(15).min(deadline - now);
                    let wait_t0 = Instant::now();
                    let Some(message) =
                        host.wait_for_session_update(&session_id, slice, |update| {
                            update["type"] == "permission_requested"
                                || update["type"] == "turn_completed"
                        })
                    else {
                        if wait_t0.elapsed() < Duration::from_secs(1) {
                            // Host stdout closed early; do not spin to the deadline.
                            timeout_reason = Some("active_limit");
                            break 'wait;
                        }
                        if last_copy.elapsed() >= Duration::from_secs(60) {
                            copy_artifacts(profile.root(), &out, &session_id);
                            last_copy = Instant::now();
                            let pw = provider_wait_from_disk(
                                profile.root(),
                                &session_id,
                                retry_backoff_secs,
                            );
                            let wall = started.elapsed().as_secs_f64();
                            result["provider_wait_secs"] = json!(pw);
                            result["wall_secs"] = json!(wall);
                            result["active_secs"] = json!((wall - pw).max(0.0));
                            result["timeout_reason"] = Value::Null;
                            write_windagent(&out, &result);
                        }
                        continue 'wait;
                    };
                    let update = &message["params"]["update"];
                    if update["type"] == "permission_requested" {
                        permissions += 1;
                        last_activity = Instant::now();
                        let _ = host.request_with_timeout(
                            "permission/respond",
                            json!({
                                "request_id": update["request_id"],
                                "approval_token": update["approval_token"],
                                "decision": "allow_once",
                            }),
                            Duration::from_secs(60),
                        );
                        continue 'wait;
                    }
                    if update["turn_id"].as_str() == Some(turn_id.as_str()) {
                        state = update.clone();
                        break 'wait;
                    }
                }
                result["turn_attempts"] = json!(attempt);
                let failed = state.get("state").and_then(Value::as_str) == Some("failed");
                if !failed {
                    break 'attempts;
                }
                let error_text = turn_failure_text(&state);
                turn_failures.push(error_text.clone());
                result["turn_failures"] = json!(turn_failures);
                let backoff = match classify_turn_failure(&error_text) {
                    TurnFailure::Provider if u64::from(provider_retries) < turn_retries_max => {
                        let backoff = provider_backoff_secs(provider_retries);
                        provider_retries += 1;
                        backoff
                    }
                    TurnFailure::MaxSteps if maxstep_retries < 4 => {
                        maxstep_retries += 1;
                        60
                    }
                    _ => break 'attempts,
                };
                // A retry must be able to start before the effective limit:
                // the wall cap when the clock pauses on provider waits, else
                // the plain turn timeout.
                let limit = if pause_on {
                    wall_cap_deadline
                } else {
                    started + Duration::from_secs(timeout)
                };
                if Instant::now() + Duration::from_secs(backoff) >= limit {
                    break 'attempts;
                }
                eprintln!(
                    "deepswe: turn attempt {attempt} failed ({error_text}); backing off {backoff}s and retrying"
                );
                retry_backoff_secs += backoff as f64;
                result["retry_backoff_secs"] = json!(retry_backoff_secs);
                write_windagent(&out, &result);
                let mut remaining = backoff;
                while remaining > 0 {
                    let chunk = remaining.min(60);
                    std::thread::sleep(Duration::from_secs(chunk));
                    remaining -= chunk;
                    copy_artifacts(profile.root(), &out, &session_id);
                }
                // Reset for the next attempt (only reached when retrying).
                state = Value::String("timeout".into());
                timeout_reason = None;
            }
            agent_elapsed = started.elapsed().as_secs_f64();
            if state == Value::String("timeout".into()) {
                let _ = host.request_with_timeout(
                    "session/cancel",
                    json!({ "session_id": session_id }),
                    Duration::from_secs(30),
                );
            }
            result["turn_attempts"] = json!(attempt);
            result["turn_failures"] = json!(turn_failures);
            result["retry_backoff_secs"] = json!(retry_backoff_secs);
            let provider_wait =
                provider_wait_from_disk(profile.root(), &session_id, retry_backoff_secs);
            result["provider_wait_secs"] = json!(provider_wait);
            result["wall_secs"] = json!(agent_elapsed);
            result["active_secs"] = json!((agent_elapsed - provider_wait).max(0.0));
            result["timeout_reason"] = if state == Value::String("timeout".into()) {
                json!(timeout_reason.unwrap_or("active_limit"))
            } else {
                Value::Null
            };
            turn_state = state;
        }
        result["turn"] = turn_state;
        result["agent_elapsed_secs"] = json!(agent_elapsed);
        result["permissions_allowed"] = json!(permissions);
        write_windagent(&out, &result);

        // Guest patch: sync host-side edits into the guest, then diff the index
        // against the post-setup tree so committed agent changes are kept even
        // when the later vm/import fails.
        if !aborted && prompt_present && !snapshot_cfg.only {
            match manager.sync_work_to_guest(&session_id) {
                Ok(o) => {
                    result["phases"]["sync_work_to_guest"] = json!({
                        "exit": o.exit_code, "timed_out": o.timed_out,
                        "elapsed_ms": o.duration.as_millis(),
                    });
                }
                Err(e) => {
                    result["phases"]["sync_work_to_guest"] = json!({ "error": e.to_string() });
                }
            }
            write_windagent(&out, &result);
            let base = setup_tree.clone().unwrap_or_else(|| "swe-base".to_string());
            // A throwaway index keeps the agent's own index untouched.
            let script = format!(
                "export GIT_INDEX_FILE=/tmp/.bench-patch-index; rm -f \"$GIT_INDEX_FILE\"; git add -A >/dev/null 2>&1; git diff --cached --binary {base}"
            );
            match manager.exec(
                &session_id,
                &script,
                "/tmp/work",
                Duration::from_secs(300),
                &|| false,
            ) {
                Ok(o) => {
                    let mut patch = o.stdout.clone();
                    let mut phase = json!({
                        "exit": o.exit_code,
                        "bytes": patch.len(),
                        "timed_out": o.timed_out,
                        "truncated": o.truncated,
                        "base": base,
                    });
                    if o.truncated {
                        // Exec output was cut at the collect ceiling; re-run the
                        // diff into the /work share and read the file host-side.
                        let redirect = format!(
                            "export GIT_INDEX_FILE=/tmp/.bench-patch-index; rm -f \"$GIT_INDEX_FILE\"; git add -A >/dev/null 2>&1; git diff --cached --binary {base} > /work/.windagent-guest.patch"
                        );
                        match manager.exec(
                            &session_id,
                            &redirect,
                            "/tmp/work",
                            Duration::from_secs(300),
                            &|| false,
                        ) {
                            Ok(ro) => {
                                phase["redirect_exit"] = json!(ro.exit_code);
                                let redirect_ok = ro.exit_code == Some(0) && !ro.timed_out;
                                if let Ok(paths) = manager.paths(&session_id) {
                                    let host_patch =
                                        paths.work_dir().join(".windagent-guest.patch");
                                    if redirect_ok && let Ok(bytes) = std::fs::read(&host_patch) {
                                        // The file holds the whole diff, so the
                                        // patch is no longer truncated.
                                        patch = bytes;
                                        phase["truncated"] = json!(false);
                                        phase["rescued_from_file"] = json!(true);
                                    }
                                    let _ = std::fs::remove_file(&host_patch);
                                }
                            }
                            Err(e) => phase["redirect_error"] = json!(e.to_string()),
                        }
                    }
                    let _ = std::fs::write(out.join("guest.patch"), &patch);
                    phase["bytes"] = json!(patch.len());
                    result["phases"]["guest_patch"] = phase;
                }
                Err(e) => {
                    result["phases"]["guest_patch"] =
                        json!({ "error": e.to_string(), "base": base });
                }
            }
            write_windagent(&out, &result);
        }

        // P5.5: selector trong guest trước verifier — chọn patch thắng
        // vào .bench-artifacts/model.patch và ghi selection.json.
        // K=1 (không DEEP_SELECT_DIRS) không bao giờ chạy bước này.
        if !aborted && !snapshot_cfg.only && select_dirs.len() >= 2 {
            let bundles = load_select_bundles(&select_dirs);
            let selection = select_candidates(
                &manager,
                &session_id,
                &bundles,
                &out,
                select_timeout_secs,
                analyze_selection,
            );
            result["phases"]["select"] = json!({
                "chosen": selection["chosen"],
                "fallback": selection["fallback"],
                "reason": selection["reason"],
                "commands_run": selection["budget"]["commands_run"],
                "capped": selection["budget"]["capped"],
            });
            write_windagent(&out, &result);
        }

        if !aborted
            && !snapshot_cfg.only
            && let Some(script) = opt_file("DEEP_EVAL_FILE")
        {
            let t0 = Instant::now();
            match manager.exec(
                &session_id,
                &script,
                "/tmp/work",
                Duration::from_secs(eval_timeout),
                &|| false,
            ) {
                Ok(o) => {
                    write_exec_outcome(&out.join("eval.out"), "eval", &o);
                    result["phases"]["eval"] = json!({
                        "exit": o.exit_code, "timed_out": o.timed_out,
                        "rejected": o.rejected, "truncated": o.truncated,
                        "elapsed_secs": t0.elapsed().as_secs_f64(),
                    });
                }
                Err(e) => {
                    result["phases"]["eval"] = json!({ "error": e.to_string() });
                }
            }
        }
        write_windagent(&out, &result);

        if do_import {
            let _ = manager.sync_guest_to_work(&session_id);
            let import_timeout = parse_secs("DEEP_IMPORT_TIMEOUT_SECS", 900);
            result["phases"]["vm_import"] = match host.request_with_timeout(
                "vm/import",
                json!({ "session_id": session_id }),
                Duration::from_secs(import_timeout),
            ) {
                Some(imported) => imported,
                None => json!({ "error": "timeout", "secs": import_timeout }),
            };
            write_windagent(&out, &result);
        }

        result["phases"]["vm_delete_keep_data"] = match host.request_with_timeout(
            "vm/delete",
            json!({ "session_id": session_id, "delete_data": false }),
            Duration::from_secs(120),
        ) {
            Some(deleted) => deleted,
            None => json!({ "error": "timeout", "secs": 120u64 }),
        };
        write_windagent(&out, &result);
        eprintln!("deepswe: deleting VM (keep data) before host shutdown");
        std::thread::sleep(Duration::from_secs(2));
        result["phases"]["shutdown"] = match host.shutdown_with_timeout(Duration::from_secs(120)) {
            Some(status) => json!({ "exit": status.code() }),
            None => json!({ "error": "timeout", "secs": 120u64 }),
        };
        let _ = manager.kill(&session_id);
        write_windagent(&out, &result);
    };
    let harness_panic = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(&mut run_body))
    {
        Ok(()) => None,
        Err(payload) => Some(panic_message(&payload)),
    };
    if let Some(message) = harness_panic {
        eprintln!("deepswe: harness panic caught: {message}");
        result["harness_panic"] = json!(message);
        // The VM manager lived inside the closure; a panic before its final
        // kill would leave openvmm running, so kill the session's VM here.
        if let Some(sid) = result["session_id"].as_str() {
            let manager = VmManager::new(VmRoot::with_runtime_root(
                data_root.clone(),
                runtime_root.clone(),
            ));
            let killed = manager.kill(sid);
            result["phases"]["panic_vm_kill"] = json!({ "ok": killed.is_ok() });
        }
    }
    copy_artifacts(
        profile.root(),
        &out,
        result["session_id"].as_str().unwrap_or(""),
    );
    result["total_elapsed_secs"] = json!(started_all.elapsed().as_secs_f64());
    write_windagent(&out, &result);
    eprintln!("deepswe: {result}");
}

/// Recursive copy workspace -> work\, skipping heavy generated dirs that the
/// product sync also excludes. Existing files in dst (e.g. gateway config
/// written at attach time) are kept unless overwritten by the same path.
fn copy_tree(src: &Path, dst: &Path) {
    let entries = match std::fs::read_dir(src) {
        Ok(e) => e,
        Err(_) => return,
    };
    let _ = std::fs::create_dir_all(dst);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == "node_modules" || name_str == "target" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        match std::fs::symlink_metadata(&from) {
            Ok(md) if md.is_dir() => copy_tree(&from, &to),
            Ok(_) => {
                let _ = std::fs::copy(&from, &to);
            }
            Err(_) => {}
        }
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(walk(&path));
            } else {
                found.push(path);
            }
        }
    }
    found
}

// ---------------------------------------------------------------------------
// Unit tests for the pure harness logic (no VM, no network)
// ---------------------------------------------------------------------------

fn finished_line(started: i64, ended: i64, first_byte_ms: Option<u64>, stop_reason: &str) -> Value {
    let mut payload = json!({ "started": started, "ended": ended, "stop_reason": stop_reason });
    if let Some(first_byte_ms) = first_byte_ms {
        payload["first_byte_ms"] = json!(first_byte_ms);
    }
    json!({ "type": "model_call_finished", "ts": ended, "payload": payload })
}

fn started_line(ts: i64) -> Value {
    json!({ "type": "model_call_started", "ts": ts, "payload": { "call_id": "c1" } })
}

fn approx(got: f64, expected: f64) {
    assert!(
        (got - expected).abs() < 0.001,
        "got {got}, expected {expected}"
    );
}

#[test]
fn session_stall_watchdog_threshold() {
    assert!(!session_stalled(Duration::from_secs(1199), 1200));
    assert!(session_stalled(Duration::from_secs(1200), 1200));
    // 0 disables the watchdog.
    assert!(!session_stalled(Duration::from_secs(86_400), 0));
}

#[test]
fn session_log_len_reads_the_live_log() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert_eq!(session_log_len(dir.path(), "s1"), 0);
    let sessions = dir.path().join("data-v4").join("sessions").join("2026");
    std::fs::create_dir_all(&sessions).expect("sessions dir");
    std::fs::write(sessions.join("s1.jsonl"), b"{}\n{}\n").expect("log");
    assert_eq!(session_log_len(dir.path(), "s1"), 6);
}

#[test]
fn provider_wait_counts_first_byte_excess_only() {
    let lines = vec![
        finished_line(0, 5_000, Some(20_000), "end_turn"),
        finished_line(0, 5_000, Some(10_000), "end_turn"),
        finished_line(0, 5_000, None, "end_turn"),
    ];
    approx(provider_wait_secs(&lines, 0.0), 5.0);
}

#[test]
fn provider_wait_counts_error_duration_and_gap() {
    // first-byte excess 25 s + error duration 30 s + gap 60 s + back-off 10 s.
    let lines = vec![
        finished_line(1_000, 31_000, Some(40_000), "error"),
        started_line(91_000),
    ];
    approx(provider_wait_secs(&lines, 10.0), 125.0);
}

#[test]
fn provider_wait_gap_only_after_error() {
    let lines = vec![
        // No gap after a successful call, however long the pause was.
        finished_line(0, 10_000, None, "end_turn"),
        started_line(60_000),
        // Error duration counts even without a following started line.
        finished_line(1_000, 31_000, None, "error"),
    ];
    approx(provider_wait_secs(&lines, 0.0), 30.0);
}

#[test]
fn provider_wait_empty_lines_keep_backoff() {
    approx(provider_wait_secs(&[], 42.0), 42.0);
    approx(provider_wait_secs(&[], -5.0), 0.0);
}

#[test]
fn deep_host_env_parsing() {
    assert!(parse_deep_host_env(None).is_empty());
    assert_eq!(
        parse_deep_host_env(Some("A=1;B=x=y;;C=")),
        vec![
            ("A".to_string(), "1".to_string()),
            ("B".to_string(), "x=y".to_string()),
            ("C".to_string(), String::new()),
        ]
    );
    assert!(parse_deep_host_env(Some("bad")).is_empty());
}

#[test]
fn pause_and_retry_policy() {
    assert!(pause_enabled(None));
    assert!(!pause_enabled(Some("0")));
    assert!(!pause_enabled(Some(" 0 ")));
    assert!(pause_enabled(Some("1")));

    assert_eq!(
        classify_turn_failure("Provider trả lỗi: 500"),
        TurnFailure::Provider
    );
    assert_eq!(
        classify_turn_failure("Đã vượt quá số bước tối đa (8)."),
        TurnFailure::MaxSteps
    );
    assert_eq!(classify_turn_failure("boom"), TurnFailure::Other);

    assert_eq!(provider_backoff_secs(0), 60);
    assert_eq!(provider_backoff_secs(1), 120);
    assert_eq!(provider_backoff_secs(2), 240);
    assert_eq!(provider_backoff_secs(3), 480);
    assert_eq!(provider_backoff_secs(4), 600);
    assert_eq!(provider_backoff_secs(9), 600);
}

#[test]
fn session_artifact_targets_keep_parent_log() {
    // Sub-agent đi qua trước/sau đều không được chiếm `session.jsonl`.
    let files = vec![
        PathBuf::from("sessions/child-a.jsonl"),
        PathBuf::from("sessions/parent-1.jsonl"),
        PathBuf::from("sessions/child-b.jsonl"),
    ];
    assert_eq!(
        session_artifact_targets(&files, "parent-1"),
        vec![
            (files[0].clone(), "subagent-child-a.jsonl".to_string()),
            (files[1].clone(), "session.jsonl".to_string()),
            (files[2].clone(), "subagent-child-b.jsonl".to_string()),
        ]
    );
}

#[test]
fn session_artifact_targets_fall_back_to_first_file() {
    let files = vec![
        PathBuf::from("sessions/first.jsonl"),
        PathBuf::from("sessions/second.jsonl"),
    ];
    assert_eq!(
        session_artifact_targets(&files, "missing-parent"),
        vec![
            (files[0].clone(), "session.jsonl".to_string()),
            (files[1].clone(), "subagent-second.jsonl".to_string()),
        ]
    );
    assert!(session_artifact_targets(&[], "anything").is_empty());
}

#[test]
fn copy_artifacts_puts_parent_log_in_session_jsonl() {
    let base = std::env::temp_dir().join(format!("wa-bench-copy-artifacts-{}", std::process::id()));
    let sessions = base.join("profile").join("data-v4").join("sessions");
    let out = base.join("out");
    std::fs::create_dir_all(&sessions).expect("sessions dir");
    std::fs::create_dir_all(&out).expect("out dir");
    std::fs::write(sessions.join("parent-9.jsonl"), "PARENT\n").expect("write parent");
    std::fs::write(sessions.join("child-9.jsonl"), "CHILD\n").expect("write child");

    copy_artifacts(&base.join("profile"), &out, "parent-9");

    assert_eq!(
        std::fs::read_to_string(out.join("session.jsonl")).expect("session.jsonl"),
        "PARENT\n"
    );
    assert_eq!(
        std::fs::read_to_string(out.join("subagent-child-9.jsonl")).expect("subagent log"),
        "CHILD\n"
    );
    let _ = std::fs::remove_dir_all(&base);
}

fn snapshot_meta_fixture() -> SnapshotMeta {
    SnapshotMeta {
        version: SNAPSHOT_VERSION,
        scratch_sha256: "a".repeat(64),
        scratch_bytes: 100,
        setup_sha256: Some("b".repeat(64)),
        base_commit: Some("0123456789abcdef0123456789abcdef01234567".to_string()),
    }
}

#[test]
fn snapshot_meta_roundtrip() {
    let meta = snapshot_meta_fixture();
    let bytes = snapshot_meta_to_bytes(&meta).expect("meta serializes");
    assert_eq!(snapshot_meta_from_bytes(&bytes), Some(meta));
    // Thư mục không tồn tại / JSON hỏng đều không có meta hợp lệ.
    assert_eq!(
        load_snapshot_meta(&PathBuf::from("wa-no-such-snapshot-dir")),
        None
    );
    assert_eq!(snapshot_meta_from_bytes(b"not json"), None);
    assert_eq!(snapshot_meta_from_bytes(b"{}"), None);
}

#[test]
fn snapshot_hash_mismatch_falls_back() {
    let meta = snapshot_meta_fixture();
    let good_hash = meta.scratch_sha256.clone();
    let good_setup = meta.setup_sha256.clone().expect("setup hash");
    let decide =
        |meta: Option<&SnapshotMeta>,
         bytes: Option<u64>,
         hash: Option<&str>,
         setup: Option<&str>,
         disk_ok: bool| { decide_snapshot_reuse(meta, bytes, hash, setup, disk_ok) };
    assert_eq!(
        decide(
            Some(&meta),
            Some(100),
            Some(&good_hash),
            Some(&good_setup),
            true
        ),
        SnapshotReuse::Reuse
    );
    // Lệch hash scratch -> chạy lại setup.
    assert_eq!(
        decide(Some(&meta), Some(100), Some("c"), Some(&good_setup), true),
        SnapshotReuse::Fallback(SnapshotFallback::HashMismatch)
    );
    assert_eq!(SnapshotFallback::HashMismatch.reason(), "hash-mismatch");
    // Kích thước lệch (hash chưa kịp tính) cũng fallback, không panic.
    assert_eq!(
        decide(Some(&meta), Some(99), None, Some(&good_setup), true),
        SnapshotReuse::Fallback(SnapshotFallback::SizeMismatch)
    );
    // Script setup đổi sau khi lưu snapshot -> setup của snapshot đã cũ.
    assert_eq!(
        decide(Some(&meta), Some(100), Some(&good_hash), Some("d"), true),
        SnapshotReuse::Fallback(SnapshotFallback::SetupMismatch)
    );
    // Không có file setup ở phase hiện tại: bỏ qua so khớp setup.
    assert_eq!(
        decide(Some(&meta), Some(100), Some(&good_hash), None, true),
        SnapshotReuse::Reuse
    );
    assert_eq!(
        decide(None, None, None, None, true),
        SnapshotReuse::Fallback(SnapshotFallback::MissingMeta)
    );
    let mut future = meta.clone();
    future.version = SNAPSHOT_VERSION + 1;
    assert_eq!(
        decide(
            Some(&future),
            Some(100),
            Some(&good_hash),
            Some(&good_setup),
            true
        ),
        SnapshotReuse::Fallback(SnapshotFallback::UnsupportedVersion)
    );
    assert_eq!(
        decide(
            Some(&meta),
            Some(100),
            Some(&good_hash),
            Some(&good_setup),
            false
        ),
        SnapshotReuse::Fallback(SnapshotFallback::DiskGuard)
    );
}

#[test]
fn snapshot_disk_guard() {
    // Không đo được chỗ trống thì không chặn (như ensure_disk_space).
    assert!(snapshot_disk_ok(None, u64::MAX, 3));
    let margin = SNAPSHOT_DISK_MARGIN_BYTES;
    assert!(snapshot_disk_ok(Some(100 + margin), 100, 1));
    assert!(!snapshot_disk_ok(Some(100 + margin - 1), 100, 1));
    // K nhân viên: cần K × scratch + biên.
    assert!(snapshot_disk_ok(Some(3 * 100 + margin), 100, 3));
    assert!(!snapshot_disk_ok(Some(3 * 100 + margin - 1), 100, 3));
    // consumers = 0 được nâng thành 1.
    assert!(snapshot_disk_ok(Some(100 + margin), 100, 0));
}

#[test]
fn snapshot_config_and_hash_helpers() {
    let cfg = snapshot_config(None, None, false);
    assert_eq!(cfg, SnapshotConfig::default());
    let cfg = snapshot_config(Some("".into()), Some("snap".into()), true);
    assert_eq!(cfg.reuse_dir, None);
    assert_eq!(cfg.save_dir, Some(PathBuf::from("snap")));
    assert!(cfg.only);

    // Vector SHA-256 chuẩn của "abc".
    assert_eq!(
        sha256_hex_bytes(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let file = std::env::temp_dir().join(format!("wa-bench-snapshot-hash-{}", std::process::id()));
    std::fs::write(&file, b"snap").expect("write temp scratch");
    assert_eq!(sha256_file_hex(&file), Some(sha256_hex_bytes(b"snap")));
    assert_eq!(sha256_file_hex(&file.with_extension("missing")), None);
    let _ = std::fs::remove_file(&file);

    let out = b"noise\nBASE_COMMIT=0123456789abcdef0123456789abcdef01234567\ntail\n";
    assert_eq!(
        parse_base_commit(out).as_deref(),
        Some("0123456789abcdef0123456789abcdef01234567")
    );
    assert_eq!(parse_base_commit(b"BASE_COMMIT=xyz\n"), None);
    let script = pristine_setup_script();
    assert!(script.contains("/opt/windagent/pristine"), "{script}");
    assert!(script.contains("/opt/windagent/base-commit"), "{script}");
    assert!(script.contains("swe-base"), "{script}");
}

#[test]
fn session_new_params_request_autonomous_mode() {
    use windagent_protocol::v3::SessionNewParams;
    use windagent_session_api::SessionMode;
    use windagent_vm_api::SessionExecution;

    let payload = session_new_params(
        "ws-1",
        "meta",
        "muse-ember-1.1",
        2,
        4096,
        6,
        "default",
        Path::new("D:/nvx"),
        Path::new("D:/vm-data"),
    );
    assert_eq!(payload["mode"], "autonomous");
    // Params parse được thành đúng kiểu protocol v3 và các field còn lại
    // giữ nguyên (execution vm, model, vm settings).
    let parsed: SessionNewParams =
        serde_json::from_value(payload).expect("session/new params as protocol v3");
    assert_eq!(parsed.mode, Some(SessionMode::Autonomous));
    assert_eq!(parsed.execution, Some(SessionExecution::Vm));
    assert_eq!(parsed.model_ref.provider_id.as_str(), "meta");
    assert_eq!(parsed.model_ref.model_id.as_str(), "muse-ember-1.1");
    let vm = parsed.vm.expect("vm settings");
    assert_eq!(vm.processors.get(), 2);
    assert_eq!(vm.ram_mib.get(), 4096);
    assert_eq!(vm.scratch_gib.get(), 6);
    assert!(vm.root_workload);
}

#[test]
fn select_reset_restores_the_post_setup_tree() {
    let capture = select_capture_script("abc123");
    assert!(
        capture.contains("GIT_INDEX_FILE=/tmp/.bench-select-index"),
        "{capture}"
    );
    assert!(
        capture.contains(&format!(
            "git diff --cached --binary abc123 > {SELECT_SETUP_DELTA}"
        )),
        "{capture}"
    );
    let reset = select_reset_script("abc123");
    assert!(reset.starts_with("git reset --hard abc123"), "{reset}");
    assert!(
        reset.contains(&format!(
            "git apply --whitespace=nowarn {SELECT_SETUP_DELTA}"
        )),
        "{reset}"
    );
    assert!(
        !reset.trim_end().ends_with("true"),
        "apply failure must surface: {reset}"
    );
}

#[test]
fn select_helpers_parse_dirs_diffstat_and_probe_exit() {
    assert!(select_bundle_dirs(None).is_empty());
    assert!(select_bundle_dirs(Some("")).is_empty());
    assert!(select_bundle_dirs(Some("  ")).is_empty());
    let joined = std::env::join_paths([
        PathBuf::from("run/select/c0"),
        PathBuf::from("run/select/c1"),
    ])
    .expect("join paths");
    assert_eq!(
        select_bundle_dirs(joined.to_str()),
        vec![
            PathBuf::from("run/select/c0"),
            PathBuf::from("run/select/c1")
        ]
    );

    let patch = b"diff --git a/x b/x\n--- a/x\n+++ b/x\n+added\n-removed\n\
                  diff --git a/y b/y\n+++ b/y\n+one\n";
    let stat = patch_diffstat(patch);
    assert_eq!((stat.files, stat.added, stat.removed), (2, 2, 1));
    assert_eq!(stat.bytes, patch.len());

    assert_eq!(parse_probe_exit(b"out\n__PROBE_EXIT__=3\n"), Some(3));
    assert_eq!(
        parse_probe_exit(b"__PROBE_EXIT__=1\n__PROBE_EXIT__=0\n"),
        Some(0)
    );
    assert_eq!(parse_probe_exit(b"no marker\n"), None);

    assert_eq!(review_verdict_of("ready"), ReviewVerdict::Ready);
    assert_eq!(review_verdict_of("fix-first"), ReviewVerdict::FixFirst);
    assert_eq!(review_verdict_of("invalid"), ReviewVerdict::Invalid);
    assert_eq!(review_verdict_of("whatever"), ReviewVerdict::None);
}

#[test]
fn select_pristine_wrong_reason_and_classification() {
    assert!(pristine_wrong_reason(Some(127), ""));
    assert!(pristine_wrong_reason(
        Some(1),
        "python3: can't open file '/tmp/x.py'"
    ));
    assert!(pristine_wrong_reason(
        Some(2),
        "ModuleNotFoundError: No module named 'nope'"
    ));
    assert!(!pristine_wrong_reason(
        Some(1),
        "AssertionError: expected 3 got 4"
    ));

    // Timeout/không marker không bao giờ là pass; pristine sai lý do
    // thành invalid (bị loại) chứ không phải đỏ đúng nghĩa.
    assert_eq!(
        classify_probe_run(Some(0), false, false, false),
        ProbeOutcomeKind::Passed
    );
    assert_eq!(
        classify_probe_run(Some(1), false, false, true),
        ProbeOutcomeKind::Invalid
    );
    assert_eq!(
        classify_probe_run(Some(0), true, false, false),
        ProbeOutcomeKind::Invalid
    );
    assert_eq!(
        classify_probe_run(None, false, false, false),
        ProbeOutcomeKind::Invalid
    );
    assert_eq!(
        classify_probe_run(Some(5), false, false, false),
        ProbeOutcomeKind::Failed
    );

    let script = probe_run_script(1, "python3 /tmp/p.py", &["/tmp/p.py".to_string()]);
    assert!(script.contains("rm -f '/tmp/p.py'"), "{script}");
    assert!(
        script.contains("cp -a .bench-select/c1/tmp/. /tmp/"),
        "{script}"
    );
    assert!(
        script.contains("export PROBE_DIR=.bench-select/c1"),
        "{script}"
    );
    assert!(script.contains("(python3 /tmp/p.py);"), "{script}");
    assert!(script.contains("__PROBE_EXIT__=$?"), "{script}");
}

#[test]
fn select_failure_names_dedup_and_sentinel() {
    let output = "FAILED tests/test_a.py::test_one - assert 1 == 2\n\
                  FAILED tests/test_a.py::test_one - assert 1 == 2\n\
                  --- FAIL: TestThing (0.00s)\n\
                  \x1b[31mFAILED tests/test_b.py::test_two\x1b[0m\n";
    assert_eq!(
        failure_names(output),
        vec![
            "TestThing",
            "tests/test_a.py::test_one",
            "tests/test_b.py::test_two"
        ]
    );
    // Lệnh hỏng không parse được tên nào: một sentinel dùng chung.
    assert_eq!(
        regression_failure_names(Some(1), "build broke"),
        vec!["<command-failed>"]
    );
    assert!(regression_failure_names(Some(0), "FAILED tests/x.py::t").len() == 1);
    assert!(regression_failure_names(None, "").is_empty());
}

#[test]
fn select_bundles_load_from_staged_registry() {
    let base = std::env::temp_dir().join(format!("wa-bench-select-bundle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    for index in 0..2 {
        let dir = base.join(format!("c{index}"));
        std::fs::create_dir_all(dir.join("tmp/sub")).expect("bundle tmp");
        std::fs::create_dir_all(dir.join("var/tmp")).expect("bundle var tmp");
        std::fs::write(
            dir.join("model.patch"),
            format!("diff --git a/f{index} b/f{index}\n+x\n"),
        )
        .expect("patch");
        std::fs::write(dir.join("tmp/sub/probe.py"), "print(1)\n").expect("probe file");
        std::fs::write(dir.join("var/tmp/helper.sh"), "true\n").expect("helper");
        std::fs::write(
            dir.join("registry.json"),
            format!(
                "{{\"candidate\":{index},\"rows\":[{{\"id\":\"R1\",\"kind\":\"spec\",\
                 \"probe\":\"python3 /tmp/sub/probe.py\",\"expected\":\"1\",\"status\":\"completed\",\
                 \"masked\":false,\"unstageable\":false}}],\
                 \"review\":{{\"verdict\":\"ready\",\"open_critical\":0}}}}"
            ),
        )
        .expect("registry");
    }
    let bundles = load_select_bundles(&[base.join("c0"), base.join("c1")]);
    assert_eq!(bundles.len(), 2);
    assert_eq!(bundles[0].rows.len(), 1);
    assert_eq!(bundles[0].rows[0].probe, "python3 /tmp/sub/probe.py");
    assert_eq!(bundles[0].review_verdict, ReviewVerdict::Ready);
    assert_eq!(bundles[0].diffstat.files, 1);
    assert_eq!(bundles[0].diffstat.added, 1);
    assert_eq!(
        bundles[0].staged_guest_paths,
        vec![
            "/tmp/sub/probe.py".to_string(),
            "/var/tmp/helper.sh".to_string()
        ]
    );
    // Thư mục không tồn tại: patch rỗng + không hàng (ứng viên bị prune
    // bởi engine thay vì panic).
    let missing = load_select_bundles(&[base.join("missing")]);
    assert!(missing[0].patch.is_empty());
    assert!(missing[0].rows.is_empty());
    let _ = std::fs::remove_dir_all(&base);
}
