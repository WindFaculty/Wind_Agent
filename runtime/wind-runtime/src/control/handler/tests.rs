    use super::*;
    use crate::composition::test_support::scripted_runtime;
    use wind_kernel::RequestId;

    fn health_request() -> ControlRequest {
        ControlRequest {
            request_id: RequestId::new("req-test-health").expect("canonical request id"),
            protocol_version: wind_protocol::control::CURRENT_CONTROL_PROTOCOL_VERSION,
            deadline_ms: None,
            idempotency_key: None,
            method: ControlMethod::Health,
            payload: serde_json::Map::new(),
        }
    }

    fn task_create_request() -> ControlRequest {
        let mut payload = serde_json::Map::new();
        payload.insert("mode".to_string(), serde_json::json!("new"));
        ControlRequest {
            request_id: RequestId::new("req-test-task-create").expect("canonical request id"),
            protocol_version: wind_protocol::control::CURRENT_CONTROL_PROTOCOL_VERSION,
            deadline_ms: None,
            idempotency_key: Some(wind_protocol::IdempotencyKey::new("task-create").unwrap()),
            method: ControlMethod::TaskCreate,
            payload,
        }
    }

    /// P02 2.3: a startup recovery failure is surfaced, never swallowed. The
    /// control plane reports DEGRADED with the root cause.
    #[test]
    fn idempotency_load_failure_degrades_and_blocks_mutation() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = scripted_runtime(dir.path());
        let path = dir
            .path()
            .join(".wind")
            .join("control")
            .join("idempotency.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"{").unwrap();
        let control = RuntimeControl::new(Arc::clone(&runtime), dir.path().to_path_buf(), 1);

        let health = control.handle(&health_request());
        let view: HealthView = serde_json::from_value(health.result.unwrap()).unwrap();
        assert!(view.degraded, "{view:?}");
        assert!(view
            .degraded_reason
            .as_deref()
            .unwrap_or_default()
            .contains("idempotency"));

        let response = control.handle(&task_create_request());
        assert!(!response.ok, "{response:?}");
        assert_eq!(response.error.unwrap().code, ErrorCode::StorageError);
        assert!(runtime.sessions.list(true).unwrap().is_empty());
    }

    #[test]
    fn idempotency_persist_failure_is_exposed_and_degrades_health() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = scripted_runtime(dir.path());
        let control = RuntimeControl::new(Arc::clone(&runtime), dir.path().to_path_buf(), 1);
        let parent = dir.path().join(".wind").join("control");
        let _ = std::fs::remove_dir_all(&parent);
        std::fs::write(&parent, b"not a directory").unwrap();

        let response = control.handle(&task_create_request());
        assert!(!response.ok, "{response:?}");
        assert_eq!(response.error.unwrap().code, ErrorCode::StorageError);
        let health = control.handle(&health_request());
        let view: HealthView = serde_json::from_value(health.result.unwrap()).unwrap();
        assert!(view.degraded, "{view:?}");
        assert!(view
            .degraded_reason
            .as_deref()
            .unwrap_or_default()
            .contains("persist"));
    }

    #[test]
    fn failed_startup_recovery_reports_degraded_health() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = scripted_runtime(dir.path());
        // Every durable write now fails (the writer thread is shut down), so
        // the queued-work recovery pass cannot run.
        runtime.core.storage.shutdown();
        let control = RuntimeControl::new(Arc::clone(&runtime), dir.path().to_path_buf(), 1);
        let response = control.handle(&health_request());
        assert!(response.ok, "{response:?}");
        let view: HealthView =
            serde_json::from_value(response.result.expect("health result")).unwrap();
        assert!(view.degraded, "{view:?}");
        assert_eq!(view.status, "DEGRADED");
        let reason = view.degraded_reason.clone().unwrap_or_default();
        assert!(reason.contains("recovery"), "{view:?}");
    }
