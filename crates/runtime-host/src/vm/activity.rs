//! Nhật ký thao tác và lệnh chạy trên máy của bạn (`vm_id = "host"`).
//!
//! Lệnh agent chạy trên host đi qua `run_and_report` và để lại một bản ghi
//! audit `Command` đã che bí mật. [`sink`] nghe các bản ghi đó và ghi vào
//! [`ActivityStore`] dưới `host`, để `vm.activity.list` và `vm.activity_added`
//! có cả lệnh của phiên thường, worker điều phối và chạy nền.

use std::io;
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;
use windagent_agent_api::guest::decode_base64;
use windagent_agent_api::{GuiAction, GuiStep};
use windagent_redaction::redact_secrets;
use windagent_store::{AuditKind, AuditRecord, AuditSink, ObjectStore, Sha256Hex};
use windagent_vm_activity::{ActivityStore, FrameStore, Kind, NewActivity};

/// `vm_id` của máy đang chạy host.
pub const HOST_VM_ID: &str = "host";

/// Trả tên việc của một phiên: tên task của worker điều phối, hoặc tên phiên.
pub type WorkerResolver = Arc<dyn Fn(&str, Option<&str>) -> Option<String> + Send + Sync>;

/// Ảnh chụp của nhật ký hoạt động nằm trong object store của hồ sơ.
pub struct ObjectFrames {
    objects: ObjectStore,
}

impl ObjectFrames {
    pub fn new(objects: ObjectStore) -> Self {
        Self { objects }
    }
}

impl FrameStore for ObjectFrames {
    fn put(&self, bytes: &[u8]) -> io::Result<String> {
        self.objects
            .put_bytes(bytes)
            .map(|hash| hash.as_str().to_owned())
            .map_err(io::Error::other)
    }

    fn remove(&self, id: &str) {
        if let Ok(hash) = Sha256Hex::parse(id) {
            let _ = self.objects.remove(&hash);
        }
    }
}

/// Mở kho hoạt động của hồ sơ host; máy ảo và máy chủ dùng chung kho này.
pub fn open(root: &Path, objects: ObjectStore) -> io::Result<Arc<ActivityStore>> {
    std::fs::create_dir_all(root)?;
    let frames = Arc::new(ObjectFrames::new(objects)) as Arc<dyn FrameStore>;
    let store = ActivityStore::open(root.join("vm-activity.sqlite"), frames)
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(Arc::new(store))
}

/// Đổi một bản ghi audit lệnh host thành hoạt động của máy chủ; `None` nếu
/// bản ghi không đến từ một lệnh của phiên.
pub fn host_command(record: &AuditRecord, worker: Option<String>) -> Option<NewActivity> {
    if record.kind != AuditKind::Command {
        return None;
    }
    let data = &record.data;
    let session_id = data.get("session_id").and_then(Value::as_str)?.to_owned();
    if session_id.is_empty() {
        return None;
    }
    if data.get("sandbox").and_then(Value::as_str) == Some("vm") {
        return None;
    }
    let command = data.get("command").and_then(Value::as_str)?.to_owned();
    let command = redact_secrets(&command).0;
    let status = data
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("exited");
    let exit_code = data
        .get("exit_code")
        .and_then(Value::as_i64)
        .and_then(|code| i32::try_from(code).ok());
    let ok = status == "exited" && exit_code == Some(0);
    let duration_ms = data
        .get("duration_ms")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0);
    let at_ms = u64::try_from(record.ts.saturating_sub(duration_ms)).unwrap_or(0);
    Some(NewActivity {
        at_ms,
        kind: Kind::Command,
        session_id,
        worker: worker.map(|name| redact_secrets(&name).0),
        summary: command.clone(),
        text: Some(command),
        x: None,
        y: None,
        screen_width: None,
        screen_height: None,
        ok: Some(ok),
        tool_call_id: data
            .get("tool_call_id")
            .and_then(Value::as_str)
            .map(str::to_owned),
        exec_id: None,
        exit_code,
    })
}

/// Ghi một thao tác màn hình kèm ảnh chụp ngay sau đó. Chặn trên SQLite.
pub fn record_step(store: &ActivityStore, vm_id: &str, step: GuiStep, worker: Option<String>) {
    let frame = step
        .screen_png_b64
        .as_deref()
        .and_then(|text| decode_base64(text).ok());
    let new = NewActivity {
        at_ms: step.at_ms.get(),
        kind: match step.action {
            GuiAction::Click => Kind::Click,
            GuiAction::DoubleClick => Kind::DoubleClick,
            GuiAction::RightClick => Kind::RightClick,
            GuiAction::TypeText => Kind::Type {
                secret: step.secret,
            },
            GuiAction::PressKey => Kind::PressKey,
            GuiAction::Hotkey => Kind::Hotkey,
            GuiAction::Scroll => Kind::Scroll,
            GuiAction::SetValue => Kind::SetValue {
                secret: step.secret,
            },
            GuiAction::LaunchApp => Kind::LaunchApp,
            GuiAction::BringToFront => Kind::FocusWindow,
        },
        session_id: step.session_id.as_str().to_owned(),
        worker,
        summary: redact_secrets(&step.summary).0,
        text: step.text.map(|text| redact_secrets(&text).0),
        x: step.x,
        y: step.y,
        screen_width: step.screen_width,
        screen_height: step.screen_height,
        ok: Some(step.ok),
        tool_call_id: Some(step.tool_call_id.as_str().to_owned()),
        exec_id: None,
        exit_code: None,
    };
    if let Err(error) = store.add(vm_id, new, frame.as_deref()) {
        eprintln!("windagent-runtime-host: thao tác màn hình: {error}");
    }
}

/// Nghe audit và ghi mọi lệnh chạy trên host vào [`ActivityStore`] của máy
/// chủ. Việc ghi SQLite chạy trên blocking pool để không giữ luồng async.
pub fn sink(store: Arc<ActivityStore>, worker: WorkerResolver) -> AuditSink {
    Arc::new(move |record| {
        if record.kind != AuditKind::Command {
            return;
        }
        let store = Arc::clone(&store);
        let worker = Arc::clone(&worker);
        // Đọc phiên (SQLite) và ghi kho hoạt động (SQLite) đều là việc chặn;
        // để trong blocking pool, không chạy trên luồng gọi `audit.append`.
        let add = move || {
            let session_title = record.data.get("session_title").and_then(Value::as_str);
            let Some(session_id) = record.data.get("session_id").and_then(Value::as_str) else {
                return;
            };
            let worker = worker(session_id, session_title);
            let Some(new) = host_command(&record, worker) else {
                return;
            };
            if let Err(error) = store.add(HOST_VM_ID, new, None) {
                eprintln!("windagent-runtime-host: hoạt động máy chủ: {error}");
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                drop(handle.spawn_blocking(add));
            }
            Err(_) => add(),
        }
    })
}

/// Tên phiên worker điều phối có dạng `Worker disp_…: <tên việc>`; chỉ lấy
/// phần tên việc.
pub(crate) fn strip_worker_prefix(title: &str) -> &str {
    if let Some(rest) = title.strip_prefix("Worker disp_")
        && let Some((_, task)) = rest.split_once(": ")
    {
        return task.trim();
    }
    title
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn command_record() -> AuditRecord {
        AuditRecord::at(
            AuditKind::Command,
            json!({
                "command": "echo ok sk-proj-1234567890abcdef",
                "session_id": "ses_1",
                "session_title": "Việc A",
                "turn_id": "trn_1",
                "tool_call_id": "call_1",
                "exit_code": 0,
                "duration_ms": 40,
                "status": "exited",
            }),
            1_000,
        )
    }

    #[test]
    fn a_host_command_becomes_activity_with_identity_outcome_and_code() {
        let record = command_record();
        let activity = host_command(&record, Some("Việc A".into())).expect("command activity");
        assert_eq!(activity.kind, Kind::Command);
        assert_eq!(activity.session_id, "ses_1");
        assert_eq!(activity.worker.as_deref(), Some("Việc A"));
        assert_eq!(activity.at_ms, 960);
        assert_eq!(activity.ok, Some(true));
        assert_eq!(activity.exit_code, Some(0));
        assert_eq!(activity.tool_call_id.as_deref(), Some("call_1"));
        assert!(
            activity
                .text
                .as_deref()
                .is_some_and(|text| !text.contains("sk-proj-"))
        );
    }

    #[test]
    fn a_failed_timed_out_or_cancelled_command_is_not_ok() {
        let mut record = command_record();
        record.data["exit_code"] = json!(7);
        let failed = host_command(&record, None).expect("activity");
        assert_eq!(failed.ok, Some(false));
        assert_eq!(failed.exit_code, Some(7));
        for status in ["timed_out", "cancelled", "spawn_failed"] {
            record.data["status"] = json!(status);
            record.data["exit_code"] = json!(null);
            let activity = host_command(&record, None).expect("activity");
            assert_eq!(activity.ok, Some(false), "{status}");
            assert_eq!(activity.exit_code, None, "{status}");
        }
    }

    #[test]
    fn records_without_a_session_or_of_other_kinds_are_not_host_commands() {
        let mut record = command_record();
        assert!(host_command(&record, None).is_some());
        record.data["session_id"] = json!(null);
        assert!(host_command(&record, None).is_none());
        let mut other = command_record();
        other.kind = AuditKind::Permission;
        assert!(host_command(&other, None).is_none());
        let mut vm = command_record();
        vm.data["sandbox"] = json!("vm");
        assert!(host_command(&vm, None).is_none());
    }

    #[tokio::test]
    async fn the_sink_ignores_other_audit_kinds_without_resolving_a_worker() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let tmp = tempfile::tempdir().expect("temp");
        let objects =
            windagent_store::ObjectStore::new(&windagent_store::ProfileRoot::new(tmp.path()));
        let store = open(tmp.path(), objects).expect("activity store");
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let resolver: WorkerResolver = Arc::new(move |_, _| {
            counter.fetch_add(1, Ordering::SeqCst);
            Some("Việc A".into())
        });
        let sink = sink(store, resolver);
        let mut record = command_record();
        record.kind = AuditKind::Permission;
        sink(record);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}
