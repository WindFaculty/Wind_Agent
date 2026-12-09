//! Generate the protocol v3 JSON Schema from the Rust DTOs.

use std::path::PathBuf;

use schemars::SchemaGenerator;
use serde_json::{Value, json};
use windagent_protocol::v3::*;

macro_rules! register {
    ($generator:expr, $($type:ty),+ $(,)?) => {
        $(let _ = $generator.subschema_for::<$type>();)+
    };
}

fn definitions() -> Value {
    let mut generator = SchemaGenerator::new(
        schemars::generate::SchemaSettings::draft2020_12().with_transform(OptionalNotNull),
    );

    register!(
        generator,
        InitializeParams,
        InitializeResult,
        ShutdownParams,
        ShutdownResult,
        HealthParams,
        HealthResult,
        HostStatusParams,
        HostStatusResult,
        WorkspaceOpenParams,
        WorkspaceOpenResult,
        WorkspaceCloseParams,
        WorkspaceCloseResult,
        WorkspaceListParams,
        WorkspaceListResult,
        WorkspaceSetStorageParams,
        WorkspaceSetStorageResult,
        WorkspaceRevokeWriteParams,
        WorkspaceRevokeWriteResult,
        WorkspaceGrantWriteParams,
        WorkspaceGrantWriteResult,
        FsTreeParams,
        FsTreeResult,
        FsReadParams,
        FsReadResult,
        FsWriteParams,
        FsWriteResult,
        FsSearchParams,
        FsSearchResult,
        SessionNewParams,
        SessionNewResult,
        SessionListParams,
        SessionListResult,
        SessionLoadParams,
        SessionLoadResult,
        SessionPromptParams,
        SessionPromptResult,
        SessionCancelParams,
        SessionCancelResult,
        SessionSetModelParams,
        SessionSetModelResult,
        SessionResumeParams,
        SessionResumeResult,
        SessionCompactParams,
        SessionCompactResult,
        SessionDeleteParams,
        SessionDeleteResult,
        SessionRenameParams,
        SessionRenameResult,
        SessionSetModeParams,
        SessionSetModeResult,
        PlanExecuteParams,
        PlanExecuteResult,
        SpecGetParams,
        SpecGetResult,
        SpecUpdateTaskParams,
        SpecUpdateTaskResult,
        PermissionRespondParams,
        PermissionRespondResult,
        ChangesetListParams,
        ChangesetListResult,
        ChangesetGetParams,
        ChangesetGetResult,
        ChangesetReviewParams,
        ChangesetReviewResult,
        ModelsListParams,
        ModelsListResult,
        ModelsRefreshParams,
        ModelsRefreshResult,
        ProvidersListParams,
        ProvidersListResult,
        ProvidersUpsertParams,
        ProvidersUpsertResult,
        ProvidersRemoveParams,
        ProvidersRemoveResult,
        ProvidersTestParams,
        ProvidersTestResult,
        OllamaStatusParams,
        OllamaStatusResult,
        OllamaPullParams,
        OllamaPullResult,
        BudgetsStatusParams,
        BudgetsStatusResult,
        BrowserStatusParams,
        BrowserStatusResult,
        BrowserOpenProfileParams,
        BrowserOpenProfileResult,
        BrowserRunParams,
        BrowserRunResult,
        BrowserUpdate,
        CredentialsPromptParams,
        CredentialsPromptResult,
        CredentialsDeleteParams,
        CredentialsDeleteResult,
        CredentialsStatusParams,
        CredentialsStatusResult,
        UsageSummaryParams,
        UsageSummaryResult,
        SettingsGetParams,
        SettingsGetResult,
        SettingsUpdateParams,
        SettingsUpdateResult,
        AgentsListParams,
        AgentsListResult,
        BlobReadParams,
        BlobReadResult,
        SkillsListParams,
        SkillsListResult,
        SkillsInstallParams,
        SkillInstallPreview,
        SkillsConfirmInstallParams,
        SkillsConfirmInstallResult,
        SkillsUpsertParams,
        SkillsUpsertResult,
        SkillsRemoveParams,
        SkillsRemoveResult,
        SkillsSetEnabledParams,
        SkillsSetEnabledResult,
        SkillsChangedNotification,
        McpListParams,
        McpListResult,
        McpUpsertParams,
        McpUpsertResult,
        McpRemoveParams,
        McpRemoveResult,
        McpImportParams,
        McpImportResult,
        McpLoginParams,
        McpLoginResult,
        McpLogoutParams,
        McpLogoutResult,
        McpRestartParams,
        McpRestartResult,
        McpStatusNotification,
        HooksListParams,
        HooksListResult,
        HooksApproveParams,
        HooksApproveResult,
        HooksSetEnabledParams,
        HooksSetEnabledResult,
        MemoryListParams,
        MemoryListResult,
        MemoryUpdateParams,
        MemoryUpdateResult,
        MemoryDeleteParams,
        MemoryDeleteResult,
        MemoryUndoParams,
        MemoryUndoResult,
        CheckpointListParams,
        CheckpointListResult,
        CheckpointDiffParams,
        CheckpointDiffResult,
        CheckpointRestoreParams,
        CheckpointRestoreResult,
        LspInstallParams,
        LspInstallResult,
        LspCatalogEntry,
        LspStatusNotification,
        SessionUpdateNotification,
        WorkspaceUpdateNotification,
        HostUpdateNotification,
        ClientMethod,
        ErrorCode,
        RpcError,
    );

    Value::Object(generator.take_definitions(true))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let output = std::env::args_os().nth(1).map_or_else(
        || {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("schema")
                .join("protocol.v3.schema.json")
        },
        PathBuf::from,
    );

    let schema = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "https://windagent.invalid/protocol.v3.schema.json",
        "x-protocol-version": 3,
        "$defs": definitions(),
    });

    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let pretty = serde_json::to_string_pretty(&schema)?;
    std::fs::write(&output, format!("{pretty}\n"))?;
    println!("wrote {}", output.display());
    Ok(())
}
