//! Relays for output chunks and sync entries gathered for at least 100 ms.

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::broadcast;
use tokio::time::Duration;
use tokio_util::sync::CancellationToken;
use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::ExecId;
#[cfg(test)]
use windagent_api_v4::value::SafeU64;
use windagent_rpc::EventHub;

use super::super::Bridge;
use super::convert;

/// Minimum time output chunks or sync entries are gathered before publishing.
const STREAM_BATCH: Duration = Duration::from_millis(100);

/// Publishes output chunks gathered for at least `STREAM_BATCH` per command.
pub(super) async fn output_relay(bridge: Arc<Bridge>) {
    let mut rx = bridge.state.vm.subscribe_exec_output();
    output_relay_inner(&mut rx, &bridge.hub, &bridge.stop).await;
}

async fn output_relay_inner(
    rx: &mut broadcast::Receiver<(String, String, String)>,
    hub: &EventHub,
    stop: &CancellationToken,
) {
    let mut pending: HashMap<(String, String), String> = HashMap::new();
    let mut deadline: Option<tokio::time::Instant> = None;
    loop {
        let timer = async {
            match deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            () = stop.cancelled() => break,
            () = timer => {
                deadline = None;
                let ready = std::mem::take(&mut pending);
                for ((vm_id, exec_id), text) in ready {
                    if text.is_empty() {
                        continue;
                    }
                    hub.publish::<q::VmTopic>(
                        Some(&vm_id),
                        &q::VmEvent::ExecOutputAdded {
                            exec_id: ExecId::from(exec_id),
                            text,
                        },
                    );
                }
            }
            item = rx.recv() => match item {
                Ok((vm_id, exec_id, text)) => {
                    if text.is_empty() {
                        continue;
                    }
                    pending.entry((vm_id, exec_id)).or_default().push_str(&text);
                    if deadline.is_none() {
                        deadline = Some(tokio::time::Instant::now() + STREAM_BATCH);
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
        }
    }
}

/// Publishes sync entries gathered for at least `STREAM_BATCH` per session.
pub(super) async fn sync_relay(bridge: Arc<Bridge>) {
    let mut rx = bridge.state.vm.subscribe_sync();
    sync_relay_inner(&mut rx, &bridge.hub, &bridge.stop).await;
}

async fn sync_relay_inner(
    rx: &mut broadcast::Receiver<(String, windagent_vm_api::VmSyncEntry)>,
    hub: &EventHub,
    stop: &CancellationToken,
) {
    let mut pending: Vec<(String, q::VmSyncEntry)> = Vec::new();
    let mut deadline: Option<tokio::time::Instant> = None;
    loop {
        let timer = async {
            match deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            () = stop.cancelled() => break,
            () = timer => {
                deadline = None;
                for (vm_id, entry) in pending.drain(..) {
                    hub.publish::<q::VmTopic>(Some(&vm_id), &q::VmEvent::SyncRecorded(entry));
                }
            }
            item = rx.recv() => match item {
                Ok((vm_id, entry)) => {
                    pending.push((vm_id, convert::sync_entry(entry)));
                    if deadline.is_none() {
                        deadline = Some(tokio::time::Instant::now() + STREAM_BATCH);
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
        }
    }
}

#[cfg(test)]
mod relay_tests {
    use super::*;
    use tokio::sync::broadcast;

    #[tokio::test]
    async fn output_chunks_are_coalesced_for_at_least_100_ms() {
        let (tx, mut rx) = broadcast::channel(8);
        let hub = Arc::new(EventHub::default());
        let stop = CancellationToken::new();
        let worker = {
            let hub = Arc::clone(&hub);
            let stop = stop.clone();
            tokio::spawn(async move { output_relay_inner(&mut rx, &hub, &stop).await })
        };
        tx.send(("vm-1".to_string(), "exec-1".to_string(), "a".to_string()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        tx.send(("vm-1".to_string(), "exec-1".to_string(), "b".to_string()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(hub.watermark::<q::VmTopic>(Some("vm-1")).seq.get(), 0);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(hub.watermark::<q::VmTopic>(Some("vm-1")).seq.get(), 1);
        tx.send(("vm-1".to_string(), "exec-1".to_string(), "c".to_string()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(140)).await;
        assert_eq!(hub.watermark::<q::VmTopic>(Some("vm-1")).seq.get(), 2);
        stop.cancel();
        let _ = worker.await;
    }

    #[tokio::test]
    async fn sync_entries_are_coalesced_for_at_least_100_ms() {
        let (tx, mut rx) = broadcast::channel(8);
        let hub = Arc::new(EventHub::default());
        let stop = CancellationToken::new();
        let worker = {
            let hub = Arc::clone(&hub);
            let stop = stop.clone();
            tokio::spawn(async move { sync_relay_inner(&mut rx, &hub, &stop).await })
        };
        let entry = |files_changed| windagent_vm_api::VmSyncEntry {
            at_ms: SafeU64::new(1),
            direction: windagent_vm_api::VmSyncDirection::VmToWork,
            trigger: windagent_vm_api::VmSyncTrigger::Exec,
            files_changed: SafeU64::new(files_changed),
            files_deleted: SafeU64::new(0),
            conflicts: Vec::new(),
            duration_ms: SafeU64::new(1),
            error: None,
        };
        tx.send(("vm-1".to_string(), entry(1))).unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        tx.send(("vm-1".to_string(), entry(2))).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(hub.watermark::<q::VmTopic>(Some("vm-1")).seq.get(), 0);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(hub.watermark::<q::VmTopic>(Some("vm-1")).seq.get(), 2);
        stop.cancel();
        let _ = worker.await;
    }
}
