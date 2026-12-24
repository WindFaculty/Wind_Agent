use super::*;

pub(super) async fn unpack_workspace_into_guest(
    agent_vm: &AgentVmService,
    vm_name: &str,
    session_id: &str,
    workspace_root: &Path,
) -> Result<PackManifest, String> {
    let root = workspace_root.to_path_buf();
    let guest_work = format!("/agents/{session_id}/work");
    let cmd = tokio::task::spawn_blocking(move || {
        pack_workspace_for_guest(&root, &guest_work, &PackOptions::default())
    })
    .await
    .map_err(|error| format!("tác vụ đóng gói workspace bị hủy: {error}"))?
    .map_err(|error| format!("Đóng gói workspace thất bại: {error}"))?;

    let mut handle = agent_vm
        .spawn_in_session_with_stdin(
            vm_name,
            session_id,
            &cmd.argv,
            &[],
            true,
            Some(format!("agent-vm-unpack:{session_id}")),
        )
        .await?;
    let exec_id = handle.exec_id.clone();

    if cmd.stdin_bytes.is_empty() {
        agent_vm.write_stdin(vm_name, &exec_id, &[], true).await?;
    } else {
        let mut offset = 0usize;
        while offset < cmd.stdin_bytes.len() {
            let end = (offset + MAX_GUESTD_INPUT_BYTES).min(cmd.stdin_bytes.len());
            let close = end == cmd.stdin_bytes.len();
            agent_vm
                .write_stdin(vm_name, &exec_id, &cmd.stdin_bytes[offset..end], close)
                .await?;
            offset = end;
        }
    }

    let mut stderr = Vec::new();
    let exit = tokio::time::timeout(WORKSPACE_UNPACK_TIMEOUT, async {
        loop {
            match handle.next_event().await {
                Some(ExecEvent::Output {
                    stream: Stream::Stderr,
                    data,
                    ..
                }) => {
                    let room = (16 * 1024usize).saturating_sub(stderr.len());
                    if room > 0 {
                        stderr.extend_from_slice(&data[..data.len().min(room)]);
                    }
                }
                Some(ExecEvent::Output { .. }) => {}
                Some(ExecEvent::Exit(exit)) => return Ok(exit),
                Some(ExecEvent::Lost { reason }) => {
                    return Err(format!(
                        "Mất kết nối daemon guest khi giải nén workspace: {reason}"
                    ));
                }
                None => {
                    return Err("Kênh guestd đóng khi đang giải nén workspace".to_string());
                }
            }
        }
    })
    .await
    .map_err(|_| {
        format!(
            "Quá hạn {} giây giải nén workspace vào máy ảo {vm_name}",
            WORKSPACE_UNPACK_TIMEOUT.as_secs()
        )
    })??;

    if exit.code != Some(0) {
        return Err(format!(
            "Giải nén workspace vào /agents/{session_id}/work lỗi (mã {:?}): {}",
            exit.code,
            String::from_utf8_lossy(&stderr).trim()
        ));
    }

    Ok(cmd.manifest)
}

pub(super) fn entries_to_file_changes(entries: &[GuestChangeEntry]) -> Vec<VmFileChange> {
    let mut files: Vec<VmFileChange> = entries
        .iter()
        .map(|entry| {
            let change = match entry.kind {
                GuestChangeKind::Added => VmFileChangeKind::Added,
                GuestChangeKind::Modified | GuestChangeKind::Symlink | GuestChangeKind::Special => {
                    VmFileChangeKind::Modified
                }
                GuestChangeKind::Deleted => VmFileChangeKind::Deleted,
            };
            let guest_size = (entry.kind != GuestChangeKind::Deleted)
                .then(|| SafeU64::saturating(entry.size.get()));
            VmFileChange {
                path: entry.rel.clone(),
                change,
                conflict: false,
                guest_size,
            }
        })
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files
}

pub(super) async fn resolve_concrete_model(
    state: &Models,
    requested: &ModelRef,
) -> Result<ModelRef, ErrorCode> {
    if !requested.is_auto() {
        return Ok(requested.clone());
    }
    let settings = state.settings_snapshot();
    if let Some(default_model) = settings.default_model
        && !default_model.is_auto()
    {
        return Ok(default_model);
    }
    let input = AutoResolveInput {
        caller: windagent_gateway::AutoCaller::Main,
        user_prompt: String::new(),
        context_summary: String::new(),
        has_tools: true,
        estimated_tokens: 0,
    };
    if let Ok(resolved) = state.gateway.resolve_auto(input).await {
        return Ok(resolved.chosen);
    }
    if let Some(entry) = state.gateway.list_async().await.into_iter().next() {
        return Ok(ModelRef {
            provider_id: entry.provider_id,
            model_id: entry.model_id,
        });
    }
    Err(ErrorCode::NotFound)
}

pub(super) fn map_gateway_protocol(protocol: Option<Protocol>) -> GuestGatewayProtocol {
    match protocol {
        Some(Protocol::AnthropicMessages) => GuestGatewayProtocol::Anthropic,
        Some(Protocol::OpenaiResponses) => GuestGatewayProtocol::OpenaiResponses,
        _ => GuestGatewayProtocol::OpenaiChat,
    }
}

pub(super) async fn acquire_guest_lease(
    state: &Models,
    agent_vm: &AgentVmService,
    vm_name: &str,
    session_id: &SessionId,
    model_ref: &ModelRef,
) -> Result<(LoopbackLease, GuestGatewayConfig), String> {
    let lease = state
        .loopback
        .acquire(LoopbackRun {
            session_id: session_id.clone(),
            turn_id: TurnId::from(format!("vm-shared-{}", session_id.as_str())),
            model: model_ref.clone(),
            cancel: state.shutdown.child_token(),
        })
        .await
        .map_err(|error| format!("Không cấp được lease loopback gateway: {error}"))?;

    let bridge_port = agent_vm.set_gateway_target(vm_name, lease.port()).await?;
    let protocol = map_gateway_protocol(protocol_of(state, model_ref));
    let config = GuestGatewayConfig {
        base_url: format!("http://10.0.0.1:{bridge_port}/v1"),
        token: lease.token().to_string(),
        protocol,
    };
    Ok((lease, config))
}

pub(super) fn guest_settings_from_host(
    state: &Models,
    settings: &HostSettings,
    model_ref: &ModelRef,
) -> GuestAgentSettings {
    GuestAgentSettings {
        max_steps: Some(settings.max_steps),
        command_timeout_s: Some(settings.command_timeout_s),
        context: settings.context.clone(),
        context_window: Some(SafeU64::saturating(context_window_of(state, model_ref))),
        deny_path_globs: settings.deny_path_globs.clone(),
        deny_command_prefixes: settings.deny_command_prefixes.clone(),
        web_search: settings.web_search.clone(),
        skills: settings.skills.clone(),
        memory_enabled: settings.memory.as_ref().map(|m| m.enabled),
    }
}

/// Gộp danh sách `ContentBlock` từ `session/prompt` thành `(prompt, attachments)`
/// cho `turn/start` của `guest-runtime`.
#[must_use]
pub fn split_prompt_content(content: Vec<ContentBlock>) -> (String, Vec<ContentBlock>) {
    let mut texts = Vec::new();
    let mut attachments = Vec::new();
    for block in content {
        match block {
            ContentBlock::Text { text } => texts.push(text),
            other => attachments.push(other),
        }
    }
    (texts.join("\n"), attachments)
}
