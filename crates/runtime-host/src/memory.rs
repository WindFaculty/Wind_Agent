use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;
use windagent_protocol::{ErrorCode, RuntimeEvent, TaskSnapshot, TaskState};
use windagent_redaction::redact_secrets;
use windagent_types::Profile;

const MAX_STORE_JSONL_BYTES: u64 = 512 * 1024;

#[derive(Debug, Clone)]
pub struct HostPaths {
    pub profile: Profile,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub log_dir: PathBuf,
    pub sessions_dir: PathBuf,
    pub default_workspace_dir: PathBuf,
}

impl HostPaths {
    pub fn from_root(profile: Profile, base_root: &Path) -> io::Result<Self> {
        let id = profile.app_identifier();
        let config_dir = base_root.join(id).join("config");
        let data_dir = base_root.join(id).join("data");
        let log_dir = base_root.join(id).join("logs");
        Self::new(profile, config_dir, data_dir, log_dir)
    }

    pub fn for_system_profile(profile: Profile) -> io::Result<Self> {
        let id = profile.app_identifier();
        let appdata = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let local_appdata = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let config_dir = appdata.join(id).join("config");
        let data_dir = local_appdata.join(id).join("data");
        let log_dir = local_appdata.join(id).join("logs");
        Self::new(profile, config_dir, data_dir, log_dir)
    }

    pub fn new(
        profile: Profile,
        config_dir: PathBuf,
        data_dir: PathBuf,
        log_dir: PathBuf,
    ) -> io::Result<Self> {
        let sessions_dir = data_dir.join("sessions");
        let default_workspace_dir = data_dir.join("workspaces").join("default");
        for dir in [
            &config_dir,
            &data_dir,
            &log_dir,
            &sessions_dir,
            &default_workspace_dir,
        ] {
            fs::create_dir_all(dir)?;
        }
        Ok(Self {
            profile,
            config_dir,
            data_dir,
            log_dir,
            sessions_dir,
            default_workspace_dir,
        })
    }

    pub fn state_file(&self) -> PathBuf {
        self.sessions_dir.join("state.json")
    }

    pub fn events_file(&self) -> PathBuf {
        self.sessions_dir.join("events.jsonl")
    }

    pub fn audit_file(&self) -> PathBuf {
        self.sessions_dir.join("audit.jsonl")
    }

    pub fn workspaces_file(&self) -> PathBuf {
        // G2 keeps its own registry file so the v3 `config/workspaces.json`
        // (protocol v3 workspace records) is never read or overwritten here.
        self.config_dir.join("workspaces.g2.json")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaskRecord {
    task_id: String,
    session_id: String,
    workspace_id: String,
    client_request_id: String,
    goal_prompt: String,
    state: TaskState,
    seq_no: u64,
    error_code: Option<ErrorCode>,
    output_preview: String,
    updated_utc: String,
}

impl TaskRecord {
    fn to_snapshot(&self) -> TaskSnapshot {
        TaskSnapshot {
            task_id: self.task_id.clone(),
            session_id: self.session_id.clone(),
            workspace_id: self.workspace_id.clone(),
            goal_prompt: self.goal_prompt.clone(),
            state: self.state,
            seq_no: self.seq_no,
            error_code: self.error_code,
            output_preview: self.output_preview.clone(),
            updated_utc: self.updated_utc.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PersistedState {
    profile: Option<Profile>,
    tasks: BTreeMap<String, TaskRecord>,
    client_requests: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuditRecord {
    timestamp_utc: String,
    profile: Profile,
    task_id: String,
    tool_id: String,
    decision: String,
    detail: String,
}

pub struct SessionStore {
    paths: HostPaths,
    inner: Mutex<StoreInner>,
}

struct StoreInner {
    state: PersistedState,
    workspaces: BTreeMap<String, PathBuf>,
}

impl SessionStore {
    pub fn open(paths: HostPaths) -> io::Result<Self> {
        let state = if paths.state_file().exists() {
            let raw = fs::read_to_string(paths.state_file())?;
            serde_json::from_str(&raw)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?
        } else {
            PersistedState {
                profile: Some(paths.profile),
                tasks: BTreeMap::new(),
                client_requests: BTreeMap::new(),
            }
        };

        let mut workspaces: BTreeMap<String, PathBuf> = if paths.workspaces_file().exists() {
            let raw = fs::read_to_string(paths.workspaces_file())?;
            let parsed: BTreeMap<String, String> = serde_json::from_str(&raw)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            parsed
                .into_iter()
                .map(|(k, v)| (k, PathBuf::from(v)))
                .collect()
        } else {
            BTreeMap::new()
        };

        if !workspaces.contains_key("default") {
            let canonical_default = fs::canonicalize(&paths.default_workspace_dir)?;
            workspaces.insert("default".to_string(), canonical_default);
            persist_workspaces(&paths.workspaces_file(), &workspaces)?;
        }

        if !paths.state_file().exists() {
            persist_state(&paths.state_file(), &state)?;
        }

        Ok(Self {
            paths,
            inner: Mutex::new(StoreInner { state, workspaces }),
        })
    }

    pub fn paths(&self) -> &HostPaths {
        &self.paths
    }

    pub fn register_workspace(&self, workspace_id: &str, root: &Path) -> io::Result<PathBuf> {
        let canonical = fs::canonicalize(root)?;
        let mut guard = self.lock_inner()?;
        guard
            .workspaces
            .insert(workspace_id.to_string(), canonical.clone());
        persist_workspaces(&self.paths.workspaces_file(), &guard.workspaces)?;
        Ok(canonical)
    }

    pub fn resolve_workspace(&self, workspace_id: &str) -> Result<PathBuf, ErrorCode> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorCode::BridgeUnavailable)?;
        guard
            .workspaces
            .get(workspace_id)
            .cloned()
            .ok_or(ErrorCode::PathOutOfScope)
    }

    pub fn reconcile_on_startup(&self) -> io::Result<usize> {
        let mut guard = self.lock_inner()?;
        let now = utc_timestamp_now();
        let mut recovered = 0usize;
        let mut recovery_events = Vec::new();

        for record in guard.state.tasks.values_mut() {
            if matches!(
                record.state,
                TaskState::Queued
                    | TaskState::Running
                    | TaskState::CancelRequested
                    | TaskState::CancelAcknowledged
            ) {
                let prev = record.state;
                record.state = TaskState::Interrupted;
                record.seq_no += 1;
                record.error_code = Some(ErrorCode::ProbeDisconnected);
                record.updated_utc = now.clone();
                recovered += 1;
                recovery_events.push(RuntimeEvent::TaskStateChanged {
                    event_id: Uuid::new_v4().to_string(),
                    schema_version: 1,
                    task_id: record.task_id.clone(),
                    session_id: record.session_id.clone(),
                    seq_no: record.seq_no,
                    prev_state: prev,
                    next_state: TaskState::Interrupted,
                    error_code: Some(ErrorCode::ProbeDisconnected),
                    timestamp_utc: now.clone(),
                });
            }
        }

        if recovered > 0 {
            persist_state(&self.paths.state_file(), &guard.state)?;
            for evt in &recovery_events {
                append_jsonl_redacted(&self.paths.events_file(), evt)?;
            }
        }
        Ok(recovered)
    }

    pub fn create_or_get_task(
        &self,
        session_id: &str,
        workspace_id: &str,
        client_request_id: &str,
        goal_prompt: &str,
    ) -> Result<(TaskSnapshot, bool), ErrorCode> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorCode::BridgeUnavailable)?;
        if !guard.workspaces.contains_key(workspace_id) {
            return Err(ErrorCode::PathOutOfScope);
        }

        let dedup_key = format!("{session_id}::{client_request_id}");
        if let Some(existing_id) = guard.state.client_requests.get(&dedup_key).cloned()
            && let Some(existing) = guard.state.tasks.get(&existing_id)
        {
            return Ok((existing.to_snapshot(), false));
        }

        let task_id = format!("task-{}", Uuid::new_v4());
        let now = utc_timestamp_now();
        let (clean_prompt, _) = redact_secrets(goal_prompt);
        let record = TaskRecord {
            task_id: task_id.clone(),
            session_id: session_id.to_string(),
            workspace_id: workspace_id.to_string(),
            client_request_id: client_request_id.to_string(),
            goal_prompt: clean_prompt,
            state: TaskState::Queued,
            seq_no: 1,
            error_code: None,
            output_preview: String::new(),
            updated_utc: now.clone(),
        };
        let snapshot = record.to_snapshot();
        guard.state.tasks.insert(task_id.clone(), record);
        guard
            .state
            .client_requests
            .insert(dedup_key, task_id.clone());
        persist_state(&self.paths.state_file(), &guard.state)
            .map_err(|_| ErrorCode::BridgeUnavailable)?;

        let init_event = RuntimeEvent::TaskStateChanged {
            event_id: Uuid::new_v4().to_string(),
            schema_version: 1,
            task_id,
            session_id: session_id.to_string(),
            seq_no: 1,
            prev_state: TaskState::Queued,
            next_state: TaskState::Queued,
            error_code: None,
            timestamp_utc: now,
        };
        let _ = append_jsonl_redacted(&self.paths.events_file(), &init_event);
        Ok((snapshot, true))
    }

    pub fn transition_task(
        &self,
        task_id: &str,
        next_state: TaskState,
        error_code: Option<ErrorCode>,
    ) -> Result<RuntimeEvent, ErrorCode> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorCode::BridgeUnavailable)?;
        let record = guard
            .state
            .tasks
            .get_mut(task_id)
            .ok_or(ErrorCode::InvalidResponse)?;

        if record.state.is_terminal() {
            return Err(ErrorCode::InvalidResponse);
        }

        let prev_state = record.state;
        if !is_valid_transition(prev_state, next_state) {
            return Err(ErrorCode::InvalidResponse);
        }

        record.state = next_state;
        record.seq_no += 1;
        record.error_code = error_code;
        let now = utc_timestamp_now();
        record.updated_utc = now.clone();
        let event = RuntimeEvent::TaskStateChanged {
            event_id: Uuid::new_v4().to_string(),
            schema_version: 1,
            task_id: record.task_id.clone(),
            session_id: record.session_id.clone(),
            seq_no: record.seq_no,
            prev_state,
            next_state,
            error_code,
            timestamp_utc: now,
        };

        persist_state(&self.paths.state_file(), &guard.state)
            .map_err(|_| ErrorCode::BridgeUnavailable)?;
        let _ = append_jsonl_redacted(&self.paths.events_file(), &event);
        Ok(event)
    }

    pub fn append_output(&self, task_id: &str, delta: &str) -> Result<(), ErrorCode> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| ErrorCode::BridgeUnavailable)?;
        let record = guard
            .state
            .tasks
            .get_mut(task_id)
            .ok_or(ErrorCode::InvalidResponse)?;
        let (clean, _) = redact_secrets(delta);
        if record.output_preview.len() < 8192 {
            let remaining = 8192 - record.output_preview.len();
            let slice: String = clean.chars().take(remaining).collect();
            record.output_preview.push_str(&slice);
        }
        record.updated_utc = utc_timestamp_now();
        persist_state(&self.paths.state_file(), &guard.state)
            .map_err(|_| ErrorCode::BridgeUnavailable)?;
        Ok(())
    }

    pub fn record_event(&self, event: &RuntimeEvent) {
        let _ = append_jsonl_redacted(&self.paths.events_file(), event);
    }

    pub fn record_audit(&self, task_id: &str, tool_id: &str, decision: &str, detail: &str) {
        let (clean_detail, _) = redact_secrets(detail);
        let entry = AuditRecord {
            timestamp_utc: utc_timestamp_now(),
            profile: self.paths.profile,
            task_id: task_id.to_string(),
            tool_id: tool_id.to_string(),
            decision: decision.to_string(),
            detail: clean_detail,
        };
        let _ = append_jsonl_redacted(&self.paths.audit_file(), &entry);
    }

    pub fn get_snapshot(&self, task_id: &str) -> Result<TaskSnapshot, ErrorCode> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorCode::BridgeUnavailable)?;
        guard
            .state
            .tasks
            .get(task_id)
            .map(TaskRecord::to_snapshot)
            .ok_or(ErrorCode::InvalidResponse)
    }

    pub fn list_snapshots(&self) -> Result<Vec<TaskSnapshot>, ErrorCode> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| ErrorCode::BridgeUnavailable)?;
        Ok(guard
            .state
            .tasks
            .values()
            .map(TaskRecord::to_snapshot)
            .collect())
    }

    fn lock_inner(&self) -> io::Result<std::sync::MutexGuard<'_, StoreInner>> {
        self.inner
            .lock()
            .map_err(|_| io::Error::other("session store lock poisoned"))
    }
}

fn is_valid_transition(prev: TaskState, next: TaskState) -> bool {
    match prev {
        TaskState::Queued => matches!(
            next,
            TaskState::Running
                | TaskState::CancelRequested
                | TaskState::Cancelled
                | TaskState::Failed
                | TaskState::Interrupted
        ),
        TaskState::Running => matches!(
            next,
            TaskState::CancelRequested
                | TaskState::Completed
                | TaskState::Failed
                | TaskState::Interrupted
        ),
        TaskState::CancelRequested => matches!(
            next,
            TaskState::CancelAcknowledged
                | TaskState::Cancelled
                | TaskState::FailedCleanup
                | TaskState::Interrupted
        ),
        TaskState::CancelAcknowledged => matches!(
            next,
            TaskState::Cancelled | TaskState::FailedCleanup | TaskState::Interrupted
        ),
        TaskState::Cancelled
        | TaskState::FailedCleanup
        | TaskState::Completed
        | TaskState::Failed
        | TaskState::Interrupted => false,
    }
}

fn persist_state(path: &Path, state: &PersistedState) -> io::Result<()> {
    let serialized = serde_json::to_vec_pretty(state)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    atomic_write(path, &serialized)
}

fn persist_workspaces(path: &Path, workspaces: &BTreeMap<String, PathBuf>) -> io::Result<()> {
    let serializable: BTreeMap<&str, String> = workspaces
        .iter()
        .map(|(k, v)| (k.as_str(), v.to_string_lossy().into_owned()))
        .collect();
    let serialized = serde_json::to_vec_pretty(&serializable)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    atomic_write(path, &serialized)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent directory"))?;
    let tmp = parent.join(format!(
        ".{}.tmp.{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("state"),
        Uuid::new_v4()
    ));
    {
        let mut file = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn append_jsonl_redacted<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let raw = serde_json::to_string(value)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let (clean, _) = redact_secrets(&raw);
    let line = format!("{clean}\n");
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    if file.metadata()?.len() + line.len() as u64 > MAX_STORE_JSONL_BYTES {
        drop(file);
        let mut reset = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)?;
        return reset.write_all(line.as_bytes());
    }
    file.write_all(line.as_bytes())
}

pub fn utc_timestamp_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let hour = sod / 3600;
    let min = (sod % 3600) / 60;
    let sec = sod % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z")
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u64, u64) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m, d)
}
