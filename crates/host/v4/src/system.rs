//! `system.*` and `blob.*`.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, UNIX_EPOCH};

use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::ns::system::{
    BlobEncoding, BlobRead, BlobReadParams, BlobReadResult, HostPhase, HostStatus, NoticeLevel,
    Progress, ServiceName, ServiceState, ServiceStatus, SystemEvent, SystemHealth, SystemShutdown,
    SystemStatus, SystemStatusResult, SystemTopic,
};
use windagent_api_v4::value::{Empty, SafeU64};
use windagent_disk::Sha256Hex;
use windagent_events::AnyEvent;
use windagent_host_core::state::HostState;
use windagent_rpc::Router;

use super::{Bridge, Result, error};
use windagent_host_base::base::events;
use windagent_host_base::base::events::{IndexRebuild, Notice, RecoveryProgress};

const MAX_BLOB_BYTES: u64 = 512 * 1024;
/// Time for the reply of `system.shutdown` to reach the client.
const LAST_REPLY: Duration = Duration::from_millis(200);
/// How often service availability is checked without an event to trigger it.
const SERVICE_CHECK: Duration = Duration::from_secs(5);

/// Last published service list, so `service.changed` follows actual changes.
#[derive(Default)]
pub struct SystemFeed {
    services: Mutex<Vec<ServiceStatus>>,
}

impl SystemFeed {
    #[must_use]
    pub fn new(state: &HostState) -> Self {
        Self {
            services: Mutex::new(services(state)),
        }
    }
}

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<SystemHealth, _, _>(|_, _| async { Ok(Empty {}) });
    router.handle::<SystemStatus, _, _>(|bridge, _| async move { Ok(status_result(&bridge)) });
    router.handle::<SystemShutdown, _, _>(|bridge, _| async move {
        bridge.shut_down().await;
        let stop = bridge.stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(LAST_REPLY).await;
            stop.cancel();
        });
        Ok(Empty {})
    });
    router
        .handle::<BlobRead, _, _>(|bridge, params| async move { read_blob(&bridge, params).await });
}

pub fn project(bridge: &Bridge, event: &AnyEvent) {
    if event.get::<RecoveryProgress>().is_some() || event.get::<IndexRebuild>().is_some() {
        sync_services(bridge);
        bridge
            .hub
            .publish::<SystemTopic>(None, &SystemEvent::StatusChanged(status(bridge)));
    } else if let Some(notice) = event.get::<Notice>() {
        bridge.hub.publish::<SystemTopic>(
            None,
            &SystemEvent::Notice {
                level: notice_level(notice.level),
                message: notice.message.clone(),
            },
        );
    }
}

fn notice_level(level: events::NoticeLevel) -> NoticeLevel {
    match level {
        events::NoticeLevel::Info => NoticeLevel::Info,
        events::NoticeLevel::Warning => NoticeLevel::Warning,
        events::NoticeLevel::Error => NoticeLevel::Error,
    }
}

fn same_service(left: &ServiceStatus, right: &ServiceStatus) -> bool {
    left.name == right.name && left.state == right.state && left.reason == right.reason
}

fn changed_services(previous: &[ServiceStatus], current: &[ServiceStatus]) -> Vec<ServiceStatus> {
    current
        .iter()
        .filter(|service| !previous.iter().any(|old| same_service(old, service)))
        .cloned()
        .collect()
}

/// Publishes the services whose state or reason changed since the last check.
pub fn sync_services(bridge: &Bridge) {
    let current = services(&bridge.state);
    let changed = {
        let mut previous = bridge
            .system
            .services
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let changed = changed_services(&previous, &current);
        *previous = current;
        changed
    };
    for service in changed {
        bridge
            .hub
            .publish::<SystemTopic>(None, &SystemEvent::ServiceChanged(service));
    }
}

/// Checks service state on events and every few seconds while the host runs.
pub fn spawn(bridge: Arc<Bridge>) {
    for service in &bridge.state.services {
        let mut status = service.status();
        let bridge = Arc::clone(&bridge);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = bridge.stop.cancelled() => break,
                    changed = status.changed() => match changed {
                        Ok(()) => sync_services(&bridge),
                        Err(_) => break,
                    },
                }
            }
        });
    }
    tokio::spawn(async move {
        let mut ticks = tokio::time::interval(SERVICE_CHECK);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = bridge.stop.cancelled() => break,
                _ = ticks.tick() => sync_services(&bridge),
            }
        }
    });
}

/// Version plus the time the program was built.
pub fn build_id() -> String {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        let built = std::env::current_exe()
            .and_then(|path| path.metadata()?.modified())
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |time| time.as_secs());
        format!("{}-{built:x}", env!("CARGO_PKG_VERSION"))
    })
    .clone()
}

/// A service with a process of its own, in the words of v4. One that is started
/// when it is needed counts as ready while it is stopped.
fn process_status(
    name: ServiceName,
    status: &windagent_service_process::ServiceStatus,
) -> ServiceStatus {
    use windagent_service_process::ServiceState as Process;
    let (state, reason) = match status.state {
        Process::Stopped | Process::Running => (ServiceState::Ready, None),
        Process::Starting => (ServiceState::Starting, None),
        Process::Restarting => (
            ServiceState::Restarting,
            Some("Dịch vụ vừa dừng đột ngột và đang được khởi động lại."),
        ),
        Process::Failed => (
            ServiceState::Failed,
            Some(
                "Dịch vụ dừng đột ngột nhiều lần liên tiếp. Host vẫn thử lại, cách quãng dài hơn.",
            ),
        ),
    };
    ServiceStatus {
        name,
        state,
        reason: reason.map(str::to_owned),
    }
}

pub fn services(state: &HostState) -> Vec<ServiceStatus> {
    let ready = |name| ServiceStatus {
        name,
        state: ServiceState::Ready,
        reason: None,
    };
    // Without a process of its own a service runs inside this one.
    let of = |name: ServiceName, process: &str| {
        let status = state
            .services
            .iter()
            .map(|service| service.status().borrow().clone())
            .find(|status| status.name == process);
        status.map_or_else(|| ready(name), |status| process_status(name, &status))
    };
    let vm = state.vm.probe();
    let vm = match vm.reason() {
        None => of(ServiceName::Vm, "vm"),
        Some(reason) => ServiceStatus {
            name: ServiceName::Vm,
            state: ServiceState::Disabled,
            reason: Some(reason.to_owned()),
        },
    };
    vec![
        vm,
        of(ServiceName::Code, "code"),
        of(ServiceName::Desktop, "desktop"),
        of(ServiceName::Gateway, "gateway"),
    ]
}

fn status_result(bridge: &Bridge) -> SystemStatusResult {
    sync_services(bridge);
    // Taken first: a change while the status is read is then sent as well.
    let watermark = bridge.hub.watermark::<SystemTopic>(None);
    SystemStatusResult {
        status: status(bridge),
        watermark,
    }
}

fn status(bridge: &Bridge) -> HostStatus {
    let state = &bridge.state;
    let recovery = state.recovery_view();
    let (index, percent) = state.index.state();
    let (phase, progress) = if state.shutdown.is_cancelled() {
        (HostPhase::ShuttingDown, None)
    } else if index == "rebuilding" {
        let progress = Progress {
            done: SafeU64::new(percent),
            total: Some(SafeU64::new(100)),
            label: Some("Đang dựng lại chỉ mục".to_owned()),
        };
        (HostPhase::Indexing, Some(progress))
    } else if recovery.phase == "done" {
        (HostPhase::Ready, None)
    } else {
        let progress = Progress {
            done: SafeU64::new(recovery.done),
            total: (recovery.total > 0).then(|| SafeU64::new(recovery.total)),
            label: Some("Đang khôi phục việc dở của lần chạy trước".to_owned()),
        };
        (HostPhase::Recovering, Some(progress))
    };
    HostStatus {
        phase,
        progress,
        host_version: env!("CARGO_PKG_VERSION").to_owned(),
        services: services(state),
    }
}

async fn read_blob(bridge: &Bridge, params: BlobReadParams) -> Result<BlobReadResult> {
    let missing = || ApiError::new(ErrorCode::NotFound, "Không tìm thấy nội dung này.");
    let hash = Sha256Hex::parse(params.blob_id.as_str()).map_err(|_| missing())?;
    let objects = bridge.state.objects.clone();
    let bytes = tokio::task::spawn_blocking(move || objects.get(&hash))
        .await
        .map_err(error::internal)?
        .map_err(|_| missing())?;
    let offset = params.offset.map_or(0, SafeU64::get);
    let limit = params
        .max_bytes
        .map_or(MAX_BLOB_BYTES, SafeU64::get)
        .clamp(1, MAX_BLOB_BYTES);
    Ok(part(&bytes, offset, limit))
}

/// Text when the part can be read as text, base64 otherwise.
fn part(bytes: &[u8], offset: u64, limit: u64) -> BlobReadResult {
    let total = bytes.len();
    let start = usize::try_from(offset).map_or(total, |offset| offset.min(total));
    let end = start.saturating_add(limit as usize).min(total);
    let chunk = &bytes[start..end];
    let text = match std::str::from_utf8(chunk) {
        Ok(text) => Some(text),
        // The part may end inside a character; the next one starts with it.
        Err(error) if error.error_len().is_none() && end < total && error.valid_up_to() > 0 => {
            std::str::from_utf8(&chunk[..error.valid_up_to()]).ok()
        }
        Err(_) => None,
    }
    .filter(|text| !text.contains('\0'));
    let (encoding, data, read) = match text {
        Some(text) => (BlobEncoding::Utf8, text.to_owned(), text.len()),
        None => (
            BlobEncoding::Base64,
            windagent_text::encode_base64(chunk),
            chunk.len(),
        ),
    };
    let next = start + read;
    BlobReadResult {
        encoding,
        data,
        total_bytes: SafeU64::new(total as u64),
        next_offset: (next < total).then(|| SafeU64::new(next as u64)),
        media_type: media_type(bytes).map(str::to_owned),
    }
}

fn media_type(bytes: &[u8]) -> Option<&'static str> {
    const KNOWN: &[(&[u8], &str)] = &[
        (b"\x89PNG\r\n\x1a\n", "image/png"),
        (b"\xff\xd8\xff", "image/jpeg"),
        (b"GIF8", "image/gif"),
        (b"%PDF-", "application/pdf"),
    ];
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return Some("image/webp");
    }
    KNOWN
        .iter()
        .find(|(start, _)| bytes.starts_with(start))
        .map(|(_, media_type)| *media_type)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_cut_between_characters_and_reads_back_whole() {
        let text = "Tiếng Việt có dấu".repeat(5);
        let (mut offset, mut whole) = (0, String::new());
        loop {
            let part = part(text.as_bytes(), offset, 7);
            assert_eq!(part.encoding, BlobEncoding::Utf8);
            whole += &part.data;
            match part.next_offset {
                Some(next) => offset = next.get(),
                None => break,
            }
        }
        assert_eq!(whole, text);
    }

    #[test]
    fn other_content_is_base64_with_its_type() {
        let part = part(b"\x89PNG\r\n\x1a\n\0\x01", 0, 100);
        assert_eq!(part.encoding, BlobEncoding::Base64);
        assert_eq!(part.media_type.as_deref(), Some("image/png"));
        assert_eq!(part.next_offset, None);
    }

    #[test]
    fn binary_content_read_in_parts_comes_back_byte_for_byte() {
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x80, 0x9A,
            0xFE, 0xFF, 0xD9,
        ];
        let (mut offset, mut whole) = (0, Vec::new());
        loop {
            let part = part(&jpeg, offset, 6);
            assert_eq!(part.encoding, BlobEncoding::Base64);
            whole.extend(windagent_text::decode_base64(&part.data).expect("base64"));
            match part.next_offset {
                Some(next) => offset = next.get(),
                None => break,
            }
        }
        assert_eq!(whole, jpeg);
    }

    #[test]
    fn reading_past_the_end_is_empty() {
        let part = part(b"abc", 10, 5);
        assert_eq!((part.data.as_str(), part.next_offset), ("", None));
    }
}
