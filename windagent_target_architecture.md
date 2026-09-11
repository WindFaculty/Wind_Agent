wind-agent/
│
├── Cargo.toml
├── Cargo.lock
├── pyproject.toml
├── uv.lock
├── README.md
├── WIND.md
│
├── config/
│ ├── wind.toml
│ ├── models.toml
│ ├── providers.toml
│ ├── agents.toml
│ ├── tools.toml
│ ├── policy.toml
│ ├── sandbox.toml
│ ├── skills.toml
│ ├── hooks.toml
│ ├── mcp.toml
│ ├── recording.toml
│ └── logging.toml
│
│
│
├── crates/ # =========================
│ │ # RUST AUTHORITY CORE
│ │ # =========================
│ │
│ ├── wind-domain/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ │
│ │ ├── ids/
│ │ │ ├── mod.rs
│ │ │ ├── session_id.rs
│ │ │ ├── turn_id.rs
│ │ │ ├── task_id.rs
│ │ │ ├── agent_id.rs
│ │ │ ├── workspace_id.rs
│ │ │ ├── tool_call_id.rs
│ │ │ ├── artifact_id.rs
│ │ │ └── event_id.rs
│ │ │
│ │ ├── session/
│ │ │ ├── mod.rs
│ │ │ ├── session.rs
│ │ │ ├── state.rs
│ │ │ ├── turn.rs
│ │ │ ├── snapshot.rs
│ │ │ └── policy.rs
│ │ │
│ │ ├── agent/
│ │ │ ├── mod.rs
│ │ │ ├── agent.rs
│ │ │ ├── role.rs
│ │ │ ├── state.rs
│ │ │ ├── parent_child.rs
│ │ │ ├── delegation.rs
│ │ │ └── budget.rs
│ │ │
│ │ ├── task/
│ │ │ ├── mod.rs
│ │ │ ├── task.rs
│ │ │ ├── state.rs
│ │ │ ├── graph.rs
│ │ │ ├── dependency.rs
│ │ │ └── result.rs
│ │ │
│ │ ├── model/
│ │ │ ├── mod.rs
│ │ │ ├── model.rs
│ │ │ ├── capability.rs
│ │ │ ├── usage.rs
│ │ │ ├── pricing.rs
│ │ │ └── routing.rs
│ │ │
│ │ ├── provider/
│ │ ├── tool/
│ │ ├── workspace/
│ │ ├── approval/
│ │ ├── artifact/
│ │ ├── event/
│ │ ├── secret/
│ │ └── error/
│ │
│ │
│ ├── wind-contracts/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── commands/
│ │ ├── events/
│ │ ├── dto/
│ │ ├── schemas/
│ │ ├── protocol/
│ │ │
│ │ └── ports/
│ │ ├── mod.rs
│ │ ├── session_store.rs
│ │ ├── task_store.rs
│ │ ├── agent_store.rs
│ │ ├── event_store.rs
│ │ ├── artifact_store.rs
│ │ ├── approval_store.rs
│ │ ├── workspace_store.rs
│ │ ├── secret_store.rs
│ │ ├── model_gateway.rs
│ │ └── tool_executor.rs
│ │
│ │
│ ├── wind-session-runtime/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ │
│ │ ├── runtime/
│ │ │ ├── mod.rs
│ │ │ ├── session_runtime.rs
│ │ │ ├── controller.rs
│ │ │ ├── turn_manager.rs
│ │ │ └── lifecycle.rs
│ │ │
│ │ ├── lifecycle/
│ │ │ ├── create.rs
│ │ │ ├── resume.rs
│ │ │ ├── fork.rs
│ │ │ ├── pause.rs
│ │ │ ├── cancel.rs
│ │ │ ├── archive.rs
│ │ │ └── recover.rs
│ │ │
│ │ ├── snapshot/
│ │ ├── history/
│ │ ├── compaction/
│ │ └── recovery/
│ │
│ │
│ ├── wind-agent-runtime/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ │
│ │ ├── runtime/
│ │ │ ├── mod.rs
│ │ │ ├── agent_runtime.rs
│ │ │ ├── turn_controller.rs
│ │ │ ├── execution_context.rs
│ │ │ └── cancellation.rs
│ │ │
│ │ ├── state_machine/
│ │ │ ├── mod.rs
│ │ │ ├── state.rs
│ │ │ ├── transition.rs
│ │ │ ├── guard.rs
│ │ │ └── reducer.rs
│ │ │
│ │ ├── strategy/
│ │ │ ├── direct.rs
│ │ │ ├── plan_execute.rs
│ │ │ ├── react.rs
│ │ │ ├── delegate.rs
│ │ │ └── adaptive.rs
│ │ │
│ │ ├── loop_control/
│ │ │ ├── iteration.rs
│ │ │ ├── stop_condition.rs
│ │ │ ├── loop_detection.rs
│ │ │ └── completion.rs
│ │ │
│ │ ├── budget/
│ │ │ ├── token.rs
│ │ │ ├── cost.rs
│ │ │ ├── time.rs
│ │ │ ├── tool.rs
│ │ │ └── delegation.rs
│ │ │
│ │ ├── verification/
│ │ │ ├── verifier.rs
│ │ │ ├── acceptance.rs
│ │ │ ├── evidence.rs
│ │ │ └── confidence.rs
│ │ │
│ │ └── recovery/
│ │ ├── retry.rs
│ │ ├── repair.rs
│ │ ├── rollback.rs
│ │ ├── replan.rs
│ │ └── escalation.rs
│ │
│ │
│ ├── wind-orchestrator/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── orchestrator.rs
│ │ │
│ │ ├── supervisor/
│ │ │ ├── mod.rs
│ │ │ ├── supervisor.rs
│ │ │ ├── hierarchy.rs
│ │ │ └── child_manager.rs
│ │ │
│ │ ├── delegation/
│ │ │ ├── spawn.rs
│ │ │ ├── delegate.rs
│ │ │ ├── replace.rs
│ │ │ └── escalate.rs
│ │ │
│ │ ├── messaging/
│ │ │ ├── message.rs
│ │ │ ├── mailbox.rs
│ │ │ ├── inbox.rs
│ │ │ └── routing.rs
│ │ │
│ │ ├── scheduler/
│ │ │ ├── scheduler.rs
│ │ │ ├── priority.rs
│ │ │ ├── fairness.rs
│ │ │ └── local_queue.rs
│ │ │
│ │ ├── concurrency/
│ │ │ ├── limits.rs
│ │ │ ├── semaphore.rs
│ │ │ ├── agent_limit.rs
│ │ │ └── task_limit.rs
│ │ │
│ │ ├── lease/
│ │ │ ├── lease.rs
│ │ │ ├── heartbeat.rs
│ │ │ ├── fencing.rs
│ │ │ └── takeover.rs
│ │ │
│ │ └── failure_policy/
│ │ ├── retry.rs
│ │ ├── replace.rs
│ │ ├── partial.rs
│ │ ├── skip.rs
│ │ ├── escalate.rs
│ │ └── fail_parent.rs
│ │
│ │
│ ├── wind-task-runtime/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── scheduler.rs
│ │ ├── dispatcher.rs
│ │ ├── executor.rs
│ │ ├── queue.rs
│ │ ├── graph.rs
│ │ ├── dependency.rs
│ │ ├── idempotency.rs
│ │ └── recovery.rs
│ │
│ │
│ ├── wind-model-gateway/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ │
│ │ ├── gateway/
│ │ │ ├── mod.rs
│ │ │ ├── gateway.rs
│ │ │ ├── request_pipeline.rs
│ │ │ └── response_pipeline.rs
│ │ │
│ │ ├── routing/
│ │ │ ├── router.rs
│ │ │ ├── candidate.rs
│ │ │ ├── capability_matcher.rs
│ │ │ ├── health.rs
│ │ │ ├── cost.rs
│ │ │ └── fallback.rs
│ │ │
│ │ ├── normalization/
│ │ │ ├── request.rs
│ │ │ ├── response.rs
│ │ │ ├── tool_call.rs
│ │ │ ├── usage.rs
│ │ │ └── error.rs
│ │ │
│ │ ├── streaming/
│ │ │ ├── stream.rs
│ │ │ ├── assembler.rs
│ │ │ ├── commitment.rs
│ │ │ ├── cancellation.rs
│ │ │ └── event_mapper.rs
│ │ │
│ │ ├── capability/
│ │ ├── quota/
│ │ ├── pricing/
│ │ ├── rate_limit/
│ │ ├── retry/
│ │ └── health/
│ │
│ │
│ ├── wind-providers/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ │
│ │ ├── base/
│ │ │ ├── provider.rs
│ │ │ ├── transport.rs
│ │ │ ├── auth.rs
│ │ │ └── capability.rs
│ │ │
│ │ ├── openai/
│ │ ├── anthropic/
│ │ ├── google/
│ │ ├── groq/
│ │ ├── mistral/
│ │ ├── openrouter/
│ │ ├── opencode/
│ │ ├── zen/
│ │ ├── kiraai/
│ │ ├── nvidia/
│ │ ├── ollama/
│ │ └── openai_compatible/
│ │
│ │
│ ├── wind-model-catalog/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── registry/
│ │ ├── discovery/
│ │ ├── capability/
│ │ ├── pricing/
│ │ ├── alias/
│ │ ├── metadata/
│ │ └── benchmark_metadata/
│ │
│ │
│ ├── wind-tool-runtime/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ │
│ │ ├── registry/
│ │ │ ├── mod.rs
│ │ │ ├── registry.rs
│ │ │ ├── descriptor.rs
│ │ │ └── discovery.rs
│ │ │
│ │ ├── dispatcher/
│ │ │ ├── dispatcher.rs
│ │ │ ├── validation.rs
│ │ │ └── normalization.rs
│ │ │
│ │ ├── execution/
│ │ │ ├── executor.rs
│ │ │ ├── process.rs
│ │ │ ├── timeout.rs
│ │ │ ├── cancellation.rs
│ │ │ └── output.rs
│ │ │
│ │ ├── builtin/
│ │ │ ├── filesystem/
│ │ │ │ ├── read.rs
│ │ │ │ ├── write.rs
│ │ │ │ ├── edit.rs
│ │ │ │ ├── patch.rs
│ │ │ │ ├── glob.rs
│ │ │ │ └── search.rs
│ │ │ │
│ │ │ ├── shell/
│ │ │ │ ├── exec.rs
│ │ │ │ ├── stdin.rs
│ │ │ │ └── process.rs
│ │ │ │
│ │ │ ├── git/
│ │ │ │ ├── status.rs
│ │ │ │ ├── diff.rs
│ │ │ │ ├── commit.rs
│ │ │ │ ├── branch.rs
│ │ │ │ └── worktree.rs
│ │ │ │
│ │ │ ├── code/
│ │ │ │ ├── symbol.rs
│ │ │ │ ├── definition.rs
│ │ │ │ ├── reference.rs
│ │ │ │ └── diagnostic.rs
│ │ │ │
│ │ │ ├── web/
│ │ │ ├── browser/
│ │ │ ├── image/
│ │ │ └── user_input/
│ │ │
│ │ ├── result/
│ │ └── audit/
│ │
│ │
│ ├── wind-policy/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ │
│ │ ├── evaluator/
│ │ │ ├── evaluator.rs
│ │ │ ├── matcher.rs
│ │ │ └── precedence.rs
│ │ │
│ │ ├── rule/
│ │ │ ├── allow.rs
│ │ │ ├── ask.rs
│ │ │ └── deny.rs
│ │ │
│ │ ├── risk/
│ │ │ ├── classifier.rs
│ │ │ ├── filesystem.rs
│ │ │ ├── shell.rs
│ │ │ ├── network.rs
│ │ │ ├── credential.rs
│ │ │ └── desktop.rs
│ │ │
│ │ ├── scope/
│ │ │ ├── principal.rs
│ │ │ ├── workspace.rs
│ │ │ ├── tool.rs
│ │ │ └── resource.rs
│ │ │
│ │ └── audit/
│ │
│ │
│ ├── wind-approval/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── service.rs
│ │ ├── request.rs
│ │ ├── decision.rs
│ │ ├── timeout.rs
│ │ └── persistence.rs
│ │
│ │
│ ├── wind-sandbox/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── sandbox.rs
│ │ │
│ │ ├── profile/
│ │ │ ├── read_only.rs
│ │ │ ├── workspace_write.rs
│ │ │ ├── network_restricted.rs
│ │ │ └── full_access.rs
│ │ │
│ │ ├── filesystem/
│ │ ├── process/
│ │ ├── network/
│ │ ├── windows/
│ │ ├── linux/
│ │ └── macos/
│ │
│ │
│ ├── wind-workspace/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ │
│ │ ├── authority/
│ │ │ ├── resolved_context.rs
│ │ │ └── resolver.rs
│ │ │
│ │ ├── manager/
│ │ │ ├── workspace.rs
│ │ │ ├── cwd.rs
│ │ │ └── lifecycle.rs
│ │ │
│ │ ├── git/
│ │ │ ├── repository.rs
│ │ │ ├── branch.rs
│ │ │ ├── diff.rs
│ │ │ ├── checkpoint.rs
│ │ │ └── rollback.rs
│ │ │
│ │ ├── worktree/
│ │ │ ├── create.rs
│ │ │ ├── assign.rs
│ │ │ ├── merge.rs
│ │ │ └── cleanup.rs
│ │ │
│ │ ├── lock/
│ │ └── snapshot/
│ │
│ │
│ ├── wind-storage/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ │
│ │ ├── sqlite/
│ │ │ ├── mod.rs
│ │ │ ├── database.rs
│ │ │ ├── connection.rs
│ │ │ ├── transaction.rs
│ │ │ ├── wal.rs
│ │ │ ├── pragma.rs
│ │ │ │
│ │ │ └── repositories/
│ │ │ ├── session.rs
│ │ │ ├── turn.rs
│ │ │ ├── task.rs
│ │ │ ├── agent.rs
│ │ │ ├── event.rs
│ │ │ ├── approval.rs
│ │ │ ├── lease.rs
│ │ │ ├── checkpoint.rs
│ │ │ ├── memory.rs
│ │ │ └── model_usage.rs
│ │ │
│ │ ├── filesystem/
│ │ │ ├── mod.rs
│ │ │ ├── root.rs
│ │ │ ├── atomic_write.rs
│ │ │ ├── file_lock.rs
│ │ │ ├── artifact_store.rs
│ │ │ ├── snapshot_store.rs
│ │ │ ├── log_store.rs
│ │ │ ├── recording_store.rs
│ │ │ ├── screenshot_store.rs
│ │ │ └── cache_store.rs
│ │ │
│ │ ├── migration/
│ │ ├── backup/
│ │ ├── restore/
│ │ └── integrity/
│ │
│ │
│ ├── wind-event-runtime/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── bus.rs
│ │ ├── envelope.rs
│ │ ├── publisher.rs
│ │ ├── subscriber.rs
│ │ ├── sequence.rs
│ │ ├── replay.rs
│ │ └── persistence.rs
│ │
│ │
│ ├── wind-command-runtime/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── bus.rs
│ │ ├── dispatcher.rs
│ │ ├── handler.rs
│ │ ├── idempotency.rs
│ │ └── validation.rs
│ │
│ │
│ ├── wind-context-core/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── builder.rs
│ │ ├── message.rs
│ │ ├── token_budget.rs
│ │ ├── truncation.rs
│ │ ├── provenance.rs
│ │ ├── scope.rs
│ │ └── source.rs
│ │
│ │
│ ├── wind-instruction-runtime/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── loader.rs
│ │ ├── hierarchy.rs
│ │ ├── scope.rs
│ │ ├── compiler.rs
│ │ │
│ │ └── compatibility/
│ │ ├── wind_md.rs
│ │ ├── agents_md.rs
│ │ └── claude_md.rs
│ │
│ │
│ ├── wind-code-intelligence/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── lsp/
│ │ ├── tree_sitter/
│ │ ├── ast/
│ │ ├── symbols/
│ │ ├── references/
│ │ ├── definitions/
│ │ ├── diagnostics/
│ │ ├── dependency_graph/
│ │ ├── call_graph/
│ │ └── repository_map/
│ │
│ │
│ ├── wind-memory-core/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── store.rs
│ │ ├── working.rs
│ │ ├── episodic.rs
│ │ ├── semantic.rs
│ │ ├── project.rs
│ │ ├── retention.rs
│ │ └── authority.rs
│ │
│ │
│ ├── wind-skill-runtime/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── registry.rs
│ │ ├── loader.rs
│ │ ├── parser.rs
│ │ ├── matcher.rs
│ │ ├── lifecycle.rs
│ │ └── permission.rs
│ │
│ │
│ ├── wind-hook-runtime/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ │
│ │ ├── event/
│ │ │ ├── session_start.rs
│ │ │ ├── turn_start.rs
│ │ │ ├── before_model.rs
│ │ │ ├── after_model.rs
│ │ │ ├── before_tool.rs
│ │ │ ├── after_tool.rs
│ │ │ ├── tool_failure.rs
│ │ │ ├── approval_request.rs
│ │ │ ├── agent_spawn.rs
│ │ │ ├── agent_finish.rs
│ │ │ └── session_end.rs
│ │ │
│ │ ├── dispatcher.rs
│ │ ├── shell_handler.rs
│ │ ├── http_handler.rs
│ │ └── agent_handler.rs
│ │
│ │
│ ├── wind-plugin-runtime/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── manifest.rs
│ │ ├── registry.rs
│ │ ├── loader.rs
│ │ ├── permission.rs
│ │ ├── lifecycle.rs
│ │ └── isolation.rs
│ │
│ │
│ ├── wind-mcp/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── client/
│ │ ├── server/
│ │ ├── registry/
│ │ ├── discovery/
│ │ │
│ │ ├── transport/
│ │ │ ├── stdio.rs
│ │ │ ├── http.rs
│ │ │ └── sse.rs
│ │ │
│ │ ├── tool/
│ │ ├── resource/
│ │ ├── prompt/
│ │ ├── search/
│ │ └── policy/
│ │
│ │
│ ├── wind-browser-runtime/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── manager.rs
│ │ ├── chromium/
│ │ ├── page/
│ │ ├── navigation/
│ │ ├── dom/
│ │ ├── action/
│ │ ├── screenshot/
│ │ ├── download/
│ │ ├── profile/
│ │ └── policy/
│ │
│ │
│ ├── wind-desktop-runtime/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── windows/
│ │ ├── application/
│ │ ├── accessibility/
│ │ │
│ │ ├── input/
│ │ │ ├── keyboard.rs
│ │ │ ├── mouse.rs
│ │ │ └── typing.rs
│ │ │
│ │ ├── screen/
│ │ ├── vision_bridge/
│ │ └── safety/
│ │
│ │
│ ├── wind-recording/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ │
│ │ ├── controller/
│ │ │ ├── controller.rs
│ │ │ ├── state_machine.rs
│ │ │ └── session.rs
│ │ │
│ │ ├── capture/
│ │ │ ├── wgc/
│ │ │ ├── d3d11/
│ │ │ ├── window/
│ │ │ └── display/
│ │ │
│ │ ├── audio/
│ │ │ ├── wasapi/
│ │ │ ├── system_audio/
│ │ │ └── microphone/
│ │ │
│ │ ├── encoder/
│ │ │ ├── nvenc/
│ │ │ ├── ffmpeg/
│ │ │ └── mux/
│ │ │
│ │ ├── segmentation/
│ │ ├── preview/
│ │ ├── recovery/
│ │ └── remux/
│ │
│ │
│ ├── wind-secrets/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── store.rs
│ │ ├── keyring.rs
│ │ ├── encryption.rs
│ │ ├── reference.rs
│ │ ├── masking.rs
│ │ └── provider_credentials.rs
│ │
│ │
│ ├── wind-artifacts/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── artifact.rs
│ │ ├── metadata.rs
│ │ ├── provenance.rs
│ │ ├── version.rs
│ │ └── storage.rs
│ │
│ │
│ ├── wind-observability/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── logging/
│ │ ├── tracing/
│ │ ├── metrics/
│ │ ├── audit/
│ │ ├── usage/
│ │ ├── cost/
│ │ └── diagnostics/
│ │
│ │
│ ├── wind-config/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── schema.rs
│ │ ├── loader.rs
│ │ ├── validator.rs
│ │ ├── environment.rs
│ │ ├── profile.rs
│ │ └── feature_flag.rs
│ │
│ │
│ ├── wind-ipc/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ │
│ │ ├── protocol/
│ │ │ ├── request.rs
│ │ │ ├── response.rs
│ │ │ ├── event.rs
│ │ │ └── error.rs
│ │ │
│ │ ├── jsonrpc/
│ │ ├── stdio/
│ │ ├── named_pipe/
│ │ ├── process/
│ │ │ ├── spawn.rs
│ │ │ ├── monitor.rs
│ │ │ ├── restart.rs
│ │ │ └── shutdown.rs
│ │ │
│ │ └── health/
│ │
│ │
│ ├── wind-api/
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── lib.rs
│ │ ├── server.rs
│ │ │
│ │ ├── routes/
│ │ │ ├── sessions.rs
│ │ │ ├── turns.rs
│ │ │ ├── tasks.rs
│ │ │ ├── agents.rs
│ │ │ ├── models.rs
│ │ │ ├── providers.rs
│ │ │ ├── tools.rs
│ │ │ ├── approvals.rs
│ │ │ ├── workspaces.rs
│ │ │ ├── artifacts.rs
│ │ │ ├── events.rs
│ │ │ └── health.rs
│ │ │
│ │ ├── middleware/
│ │ ├── auth/
│ │ ├── websocket/
│ │ └── streaming/
│ │
│ │
│ └── wind-app/
│ ├── Cargo.toml
│ └── src/
│ ├── lib.rs
│ ├── bootstrap.rs
│ ├── runtime.rs
│ ├── dependency_graph.rs
│ ├── shutdown.rs
│ └── recovery.rs
│
│
│
├── python/ # =========================
│ │ # PYTHON INTELLIGENCE LAYER
│ │ # NO EXECUTION AUTHORITY
│ │ # =========================
│ │
│ ├── wind_intelligence/
│ │ ├── pyproject.toml
│ │ └── src/
│ │ └── wind_intelligence/
│ │ ├── __init__.py
│ │ │
│ │ ├── server/
│ │ │ ├── worker.py
│ │ │ ├── lifecycle.py
│ │ │ ├── dispatcher.py
│ │ │ └── health.py
│ │ │
│ │ ├── protocol/
│ │ │ ├── request.py
│ │ │ ├── response.py
│ │ │ ├── event.py
│ │ │ └── schema.py
│ │ │
│ │ ├── planner/
│ │ │ ├── planner.py
│ │ │ ├── decomposition.py
│ │ │ ├── plan_generator.py
│ │ │ ├── replanner.py
│ │ │ └── plan_quality.py
│ │ │
│ │ ├── reasoning/
│ │ │ ├── task_classifier.py
│ │ │ ├── strategy_selector.py
│ │ │ ├── complexity.py
│ │ │ └── intent.py
│ │ │
│ │ ├── context/
│ │ │ ├── ranking.py
│ │ │ ├── reranking.py
│ │ │ ├── relevance.py
│ │ │ ├── query_expansion.py
│ │ │ ├── summarization.py
│ │ │ └── compression.py
│ │ │
│ │ ├── retrieval/
│ │ │ ├── lexical.py
│ │ │ ├── semantic.py
│ │ │ ├── hybrid.py
│ │ │ └── reranker.py
│ │ │
│ │ ├── embeddings/
│ │ │ ├── embedding.py
│ │ │ ├── chunking.py
│ │ │ ├── index.py
│ │ │ └── similarity.py
│ │ │
│ │ ├── memory/
│ │ │ ├── extraction.py
│ │ │ ├── consolidation.py
│ │ │ ├── summarization.py
│ │ │ └── relevance.py
│ │ │
│ │ ├── review/
│ │ │ ├── reviewer.py
│ │ │ ├── code_review.py
│ │ │ ├── plan_review.py
│ │ │ ├── result_review.py
│ │ │ └── risk_review.py
│ │ │
│ │ ├── verification/
│ │ │ ├── semantic_verifier.py
│ │ │ ├── evidence_score.py
│ │ │ └── confidence.py
│ │ │
│ │ ├── summarizer/
│ │ │ ├── conversation.py
│ │ │ ├── code.py
│ │ │ ├── task.py
│ │ │ └── artifact.py
│ │ │
│ │ ├── routing/
│ │ │ ├── model_scoring.py
│ │ │ ├── capability_score.py
│ │ │ ├── quality_score.py
│ │ │ └── recommendation.py
│ │ │
│ │ └── prompts/
│ │ ├── planner/
│ │ ├── reviewer/
│ │ ├── summarizer/
│ │ └── verifier/
│ │
│ │
│ ├── wind_research/
│ │ ├── pyproject.toml
│ │ └── src/
│ │ └── wind_research/
│ │ ├── researcher.py
│ │ ├── query_planner.py
│ │ ├── source_ranker.py
│ │ ├── extraction.py
│ │ ├── synthesis.py
│ │ ├── citation.py
│ │ └── fact_check.py
│ │
│ │
│ ├── wind_evaluation/
│ │ ├── pyproject.toml
│ │ └── src/
│ │ └── wind_evaluation/
│ │ ├── harness/
│ │ ├── datasets/
│ │ ├── graders/
│ │ ├── benchmarks/
│ │ ├── regression/
│ │ ├── model_quality/
│ │ ├── agent_quality/
│ │ └── reports/
│ │
│ │
│ ├── wind_video_intelligence/
│ │ ├── pyproject.toml
│ │ └── src/
│ │ └── wind_video_intelligence/
│ │ ├── episode/
│ │ │ ├── parser.py
│ │ │ └── validator.py
│ │ │
│ │ ├── script/
│ │ │ ├── generator.py
│ │ │ ├── rewrite.py
│ │ │ └── verifier.py
│ │ │
│ │ ├── storyboard/
│ │ ├── scene/
│ │ ├── action_plan/
│ │ ├── pacing/
│ │ ├── correction/
│ │ └── narration/
│ │
│ │
│ └── wind_experiments/
│ ├── notebooks/
│ ├── prompts/
│ ├── model-tests/
│ ├── retrieval-tests/
│ ├── planning-tests/
│ └── prototypes/
│
│
│
├── apps/
│ │
│ ├── cli/ # RUST
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── main.rs
│ │ ├── command/
│ │ │ ├── run.rs
│ │ │ ├── chat.rs
│ │ │ ├── exec.rs
│ │ │ ├── resume.rs
│ │ │ ├── fork.rs
│ │ │ ├── agents.rs
│ │ │ ├── sessions.rs
│ │ │ ├── models.rs
│ │ │ ├── providers.rs
│ │ │ ├── mcp.rs
│ │ │ ├── skills.rs
│ │ │ ├── plugins.rs
│ │ │ ├── doctor.rs
│ │ │ └── config.rs
│ │ │
│ │ ├── repl/
│ │ ├── rendering/
│ │ ├── streaming/
│ │ ├── approval/
│ │ └── client/
│ │
│ ├── tui/ # RUST
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── main.rs
│ │ ├── app.rs
│ │ ├── screen/
│ │ │ ├── chat.rs
│ │ │ ├── agents.rs
│ │ │ ├── tasks.rs
│ │ │ ├── sessions.rs
│ │ │ ├── providers.rs
│ │ │ └── settings.rs
│ │ │
│ │ ├── widget/
│ │ ├── diff/
│ │ ├── approval/
│ │ ├── event_stream/
│ │ └── state/
│ │
│ ├── daemon/ # RUST
│ │ ├── Cargo.toml
│ │ └── src/
│ │ ├── main.rs
│ │ ├── runtime.rs
│ │ ├── process_manager.rs
│ │ ├── worker_manager.rs
│ │ ├── recovery.rs
│ │ └── shutdown.rs
│ │
│ ├── desktop/ # RUST / TAURI NATIVE CORE
│ │ ├── src-tauri/
│ │ │ ├── Cargo.toml
│ │ │ └── src/
│ │ │ ├── main.rs
│ │ │ ├── command/
│ │ │ ├── window/
│ │ │ ├── recording/
│ │ │ ├── ipc/
│ │ │ ├── permission/
│ │ │ └── sidecar/
│ │ │
│ │ └── ui/
│ │ ├── index.html
│ │ ├── app.js
│ │ └── styles.css
│ │
│ └── web-api/ # RUST
│ ├── Cargo.toml
│ └── src/
│ └── main.rs
│
│
│
├── agents/
│ ├── builtin/
│ │ ├── general/
│ │ │ └── agent.toml
│ │ ├── planner/
│ │ │ └── agent.toml
│ │ ├── explorer/
│ │ │ └── agent.toml
│ │ ├── coder/
│ │ │ └── agent.toml
│ │ ├── reviewer/
│ │ │ └── agent.toml
│ │ ├── debugger/
│ │ │ └── agent.toml
│ │ ├── tester/
│ │ │ └── agent.toml
│ │ ├── security/
│ │ │ └── agent.toml
│ │ ├── researcher/
│ │ │ └── agent.toml
│ │ └── video/
│ │ └── agent.toml
│ │
│ └── custom/
│
│
├── skills/
│ ├── coding/
│ ├── debugging/
│ ├── testing/
│ ├── review/
│ ├── refactoring/
│ ├── architecture/
│ ├── git/
│ ├── research/
│ ├── browser/
│ ├── desktop/
│ ├── video-production/
│ └── custom/
│
│
├── plugins/
│ ├── builtin/
│ │ ├── github/
│ │ ├── filesystem/
│ │ ├── browser/
│ │ └── developer-tools/
│ └── external/
│
│
├── prompts/
│ ├── system/
│ │ ├── root-agent.md
│ │ ├── worker-agent.md
│ │ ├── planner.md
│ │ ├── reviewer.md
│ │ └── recovery.md
│ │
│ ├── agents/
│ ├── tools/
│ ├── policies/
│ ├── providers/
│ ├── context/
│ └── video/
│
│
├── schemas/
│ ├── commands/
│ ├── events/
│ ├── tools/
│ ├── models/
│ ├── providers/
│ ├── agents/
│ ├── plugins/
│ ├── skills/
│ ├── ipc/
│ └── config/
│
│
├── migrations/
│ └── sqlite/
│ ├── 0001_initial.sql
│ ├── 0002_sessions.sql
│ ├── 0003_tasks.sql
│ ├── 0004_agents.sql
│ ├── 0005_events.sql
│ ├── 0006_approvals.sql
│ ├── 0007_tool_calls.sql
│ ├── 0008_leases.sql
│ ├── 0009_artifacts.sql
│ ├── 0010_memory.sql
│ └── 0011_model_usage.sql
│
│
├── runtime/
│ └── .gitkeep
│
│
├── scripts/
│ ├── bootstrap/
│ ├── dev/
│ ├── build/
│ ├── test/
│ ├── lint/
│ ├── benchmark/
│ ├── migrate/
│ ├── release/
│ └── diagnostics/
│
│
├── tests/
│ ├── rust/
│ │ ├── unit/
│ │ ├── component/
│ │ ├── integration/
│ │ ├── contracts/
│ │ ├── sqlite/
│ │ ├── recovery/
│ │ ├── orchestration/
│ │ ├── concurrency/
│ │ ├── security/
│ │ ├── sandbox/
│ │ ├── providers/
│ │ ├── browser/
│ │ ├── desktop/
│ │ └── recording/
│ │
│ ├── python/
│ │ ├── intelligence/
│ │ ├── planner/
│ │ ├── context/
│ │ ├── retrieval/
│ │ ├── review/
│ │ ├── evaluation/
│ │ └── video/
│ │
│ ├── ipc/
│ ├── e2e/
│ ├── chaos/
│ ├── performance/
│ └── acceptance/
│
│
├── benchmarks/
│ ├── rust/
│ │ ├── agent-runtime/
│ │ ├── session-runtime/
│ │ ├── orchestration/
│ │ ├── sqlite/
│ │ ├── tool-runtime/
│ │ ├── model-gateway/
│ │ └── recording/
│ │
│ └── python/
│ ├── planning/
│ ├── retrieval/
│ ├── ranking/
│ ├── summarization/
│ └── evaluation/
│
│
├── docs/
│ ├── architecture/
│ │ ├── overview.md
│ │ ├── authority-boundaries.md
│ │ ├── rust-core.md
│ │ ├── python-intelligence.md
│ │ ├── session-runtime.md
│ │ ├── agent-runtime.md
│ │ ├── orchestration.md
│ │ ├── model-gateway.md
│ │ ├── tool-runtime.md
│ │ ├── storage.md
│ │ ├── sqlite.md
│ │ ├── filesystem.md
│ │ ├── ipc.md
│ │ ├── recovery.md
│ │ ├── browser.md
│ │ ├── desktop.md
│ │ └── recording.md
│ │
│ ├── adr/
│ ├── api/
│ ├── security/
│ ├── agents/
│ ├── providers/
│ ├── skills/
│ ├── plugins/
│ └── operations/
│
│
└── .github/
├── workflows/
│ ├── rust-unit.yml
│ ├── rust-component.yml
│ ├── python-tests.yml
│ ├── sqlite.yml
│ ├── ipc.yml
│ ├── e2e.yml
│ ├── windows.yml
│ ├── security.yml
│ ├── recording.yml
│ └── release.yml
│
└── CODEOWNERS