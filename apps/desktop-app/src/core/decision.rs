//! Local Decision Model app integration (`wind_agent_v1.md` sections 15, 26).
//!
//! AppCore owns the decision service for its own app-local trace store. The
//! service is optional: when the store cannot be opened the feature degrades
//! with a reason, and every `decision_*` command answers that reason instead
//! of rendering empty data as success.
//!
//! The selected engine name is persisted in `desktop-app.json` (machine-local
//! app preference). The production composition registers the locked engine
//! (Deem-9B-v1 Q4_K_M over `llama-server`) plus the honest `UnavailableRuntime`
//! off switch; tests register `ScriptedRuntime` explicitly.

use wind_runtime::decision::{
    BenchmarkRun, DecisionError, DecisionLogEntry, DecisionLogsQuery, DecisionMetrics,
    DecisionRecord, DecisionRecordsQuery, LocalDecisionService, LocalModelStatus, LocalRuntimeInfo,
    RuntimeLoadQuery,
};

use super::{AppCore, AppError};

fn decision_error(error: DecisionError) -> AppError {
    AppError::State(error.to_string())
}

impl AppCore {
    fn decision_service(&self) -> Result<&LocalDecisionService, AppError> {
        self.decision
            .as_ref()
            .ok_or_else(|| self.decision_unavailable())
    }

    fn decision_service_mut(&mut self) -> Result<&mut LocalDecisionService, AppError> {
        if self.decision.is_none() {
            return Err(self.decision_unavailable());
        }
        Ok(self
            .decision
            .as_mut()
            .expect("the decision service was just checked"))
    }

    fn decision_unavailable(&self) -> AppError {
        AppError::State(
            self.decision_error
                .clone()
                .unwrap_or_else(|| "local decision service is unavailable".to_string()),
        )
    }

    /// Header status. A persisted runtime that is no longer installed is
    /// named in the reason instead of being silently dropped.
    pub fn decision_status(&self) -> Result<LocalModelStatus, AppError> {
        let mut status = self.decision_service()?.status();
        if !status.configured {
            if let Some(note) = &self.decision_note {
                status.reason = Some(note.clone());
            }
        }
        Ok(status)
    }

    pub fn decision_records(
        &self,
        query: DecisionRecordsQuery,
    ) -> Result<Vec<DecisionRecord>, AppError> {
        self.decision_service()?
            .records(&query)
            .map_err(decision_error)
    }

    pub fn decision_logs(
        &self,
        query: DecisionLogsQuery,
    ) -> Result<Vec<DecisionLogEntry>, AppError> {
        self.decision_service()?
            .logs(&query)
            .map_err(decision_error)
    }

    pub fn decision_metrics(&self) -> Result<DecisionMetrics, AppError> {
        self.decision_service()?.metrics().map_err(decision_error)
    }

    pub fn decision_runtime(&self) -> Result<LocalRuntimeInfo, AppError> {
        Ok(self.decision_service()?.runtime_info())
    }

    pub fn decision_runtime_load(
        &mut self,
        query: RuntimeLoadQuery,
    ) -> Result<LocalRuntimeInfo, AppError> {
        self.decision_service_mut()?
            .load(&query)
            .map_err(decision_error)
    }

    pub fn decision_runtime_unload(&mut self) -> Result<LocalRuntimeInfo, AppError> {
        self.decision_service_mut()?
            .unload()
            .map_err(decision_error)
    }

    /// Honest empty list until `desktop/14` produces benchmark runs.
    pub fn decision_benchmarks(&self) -> Result<Vec<BenchmarkRun>, AppError> {
        Ok(self.decision_service()?.benchmarks())
    }

    /// Registry names the composition root installed (test support and the
    /// future settings surface).
    pub fn decision_available_runtimes(&self) -> Vec<String> {
        self.decision
            .as_ref()
            .map(LocalDecisionService::available_runtimes)
            .unwrap_or_default()
    }

    /// Select and persist the local model runtime. An unknown name is refused
    /// without touching the persisted value.
    pub fn set_decision_runtime(&mut self, name: Option<&str>) -> Result<(), AppError> {
        self.decision_service_mut()?
            .select(name)
            .map_err(decision_error)?;
        self.settings.decision_runtime = name.map(str::to_string);
        self.decision_note = None;
        self.save_settings()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wind_runtime::decision::{DecisionKind, DecisionRequest, ScriptedRuntime};

    fn copy_scripted_runtime(core: &mut AppCore) {
        let service = core
            .decision
            .as_mut()
            .expect("the decision store opens in a temp dir");
        service.register_runtime(Arc::new(ScriptedRuntime::new()));
    }

    #[test]
    fn default_state_selects_the_locked_engine_and_benchmarks_are_empty() {
        let dir = tempfile::tempdir().unwrap();
        let core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();

        assert_eq!(
            core.decision_available_runtimes(),
            vec!["llama.cpp".to_string(), "unavailable".to_string()],
            "the locked engine and the honest off switch are both registered"
        );

        let status = core.decision_status().unwrap();
        assert!(
            status.configured,
            "the locked engine is configured by default"
        );
        assert_eq!(status.runtime.as_deref(), Some("llama.cpp"));
        assert_eq!(
            status.state,
            wind_runtime::decision::LocalRuntimeState::Unloaded
        );
        assert!(
            status.reason.is_none(),
            "an available engine carries no reason, got {status:?}"
        );

        let info = core.decision_runtime().unwrap();
        assert!(
            info.loaded_model.is_none(),
            "nothing is loaded until load succeeds"
        );

        assert!(core.decision_benchmarks().unwrap().is_empty());
    }

    #[test]
    fn unavailable_runtime_refuses_load_with_its_reason() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
        core.set_decision_runtime(Some("unavailable")).unwrap();

        let status = core.decision_status().unwrap();
        assert!(!status.configured, "unavailable is not configured");
        assert_eq!(
            status.state,
            wind_runtime::decision::LocalRuntimeState::NotConfigured
        );
        assert!(status.reason.is_some());

        let error = core
            .decision_runtime_load(RuntimeLoadQuery::default())
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("no local model runtime has been selected"),
            "the refusal must carry the runtime reason, got {error}"
        );
        assert!(
            core.decision_runtime_unload().is_err(),
            "unload on an unavailable runtime is refused too"
        );
    }

    #[test]
    fn scripted_load_unload_status_and_logs_go_through_appcore() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
        copy_scripted_runtime(&mut core);
        core.set_decision_runtime(Some("scripted")).unwrap();

        let loaded = core
            .decision_runtime_load(RuntimeLoadQuery {
                model_path: Some("C:/models/scripted.gguf".to_string()),
            })
            .unwrap();
        assert_eq!(
            loaded.loaded_model.as_deref(),
            Some("C:/models/scripted.gguf")
        );
        assert!(loaded.last_loaded_at.is_some());
        assert_eq!(
            core.decision_status().unwrap().state,
            wind_runtime::decision::LocalRuntimeState::Ready
        );

        let info = core.decision_runtime().unwrap();
        assert_eq!(
            info.status,
            wind_runtime::decision::LocalRuntimeState::Ready
        );

        let unloaded = core.decision_runtime_unload().unwrap();
        assert_eq!(unloaded.loaded_model, None);
        assert_eq!(
            core.decision_status().unwrap().state,
            wind_runtime::decision::LocalRuntimeState::Unloaded
        );

        let logs = core.decision_logs(DecisionLogsQuery::default()).unwrap();
        assert!(
            logs.iter()
                .any(|entry| entry.message.starts_with("loading model")),
            "the loading transition must be durable, got {logs:?}"
        );
        assert!(logs
            .iter()
            .any(|entry| entry.message.starts_with("model loaded")));
        assert!(logs.iter().any(|entry| entry.message == "model unloaded"));
    }

    #[test]
    fn decisions_and_selection_survive_a_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
        copy_scripted_runtime(&mut core);
        core.set_decision_runtime(Some("scripted")).unwrap();
        core.decision_runtime_load(RuntimeLoadQuery::default())
            .unwrap();

        let outcome = core
            .decision
            .as_mut()
            .unwrap()
            .decide(&DecisionRequest {
                kind: DecisionKind::ToolSelection,
                input: r#"{"intent":"reopen test"}"#.to_string(),
                timeout_ms: None,
            })
            .unwrap();
        assert!(!outcome.is_fallback());
        drop(core);

        // The engine double is not installed by the production composition, so
        // the persisted name cannot be restored -- and the status says exactly
        // that instead of pretending.
        let reopened = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
        let status = reopened.decision_status().unwrap();
        assert!(
            status
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("scripted")),
            "an unrestorable persisted selection must be named, got {status:?}"
        );
        let records = reopened
            .decision_records(DecisionRecordsQuery::default())
            .unwrap();
        assert_eq!(records.len(), 1, "the durable trace survives a reopen");
        assert_eq!(records[0].input, r#"{"intent":"reopen test"}"#);
    }

    #[test]
    fn unknown_runtime_selection_is_refused_without_persisting() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
        let error = core.set_decision_runtime(Some("nope")).unwrap_err();
        assert!(error.to_string().contains("nope"));
        assert_eq!(core.settings().decision_runtime, None);
    }
}
