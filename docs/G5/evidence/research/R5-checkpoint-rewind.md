# R5 · Checkpoints and rewind

Read-only source survey of `codex/`, `cline/`, `gemini-cli/`, `opencode/` and `goose/` in the working directory. Every claim below cites `repo/path/file.ext:line`; anything I could not verify from source or docs is marked **[inferred]** or reported as "not found" with where I looked.

## 1. Summary table

| Project | Language / license | Snapshot mechanism | Restore scope |
|---|---|---|---|
| codex | Rust, Apache-2.0 (`codex/LICENSE`) | None for the workspace. Ghost-commit/undo snapshots are retired; `ghost_snapshot` config is compatibility-only. A separate git baseline exists for the memories subsystem, and a per-turn diff log exists for display. | Conversation only (`thread/revert`, prompt backtracking) |
| cline | TypeScript, Apache-2.0 (`cline/LICENSE`) | Current SDK snapshots into the user's own git repo (stash commits + private refs). Docs still describe a shadow repo. | Files only, chat only, or both |
| gemini-cli | TypeScript, Apache-2.0 (`gemini-cli/LICENSE`) | Shadow git repo under `~/.gemini/history/<project>` with `GIT_DIR`/`GIT_WORK_TREE` | Both files and conversation (always together) |
| opencode | TypeScript, MIT (`opencode/LICENSE`) | Shadow git object store under the global data dir, seeded by alternates from the project repo; temporary index | Staged file revert + conversation truncate; partial per file |
| goose | Rust, Apache-2.0 (`goose/LICENSE`) | None found | None |

## 2. Answers to the questions

### Q1 · Snapshot mechanism per tool

**codex.** The workspace snapshot mechanism no longer exists in this tree. `GhostSnapshotConfig` is documented as "Compatibility-only config retained so legacy `ghost_snapshot` settings continue to load even though snapshots are no longer produced" (`codex/codex-rs/core/src/config/mod.rs:262-269`), and the `GhostCommit` feature is `Stage::Removed` with key `"undo"` (`codex/codex-rs/features/src/lib.rs:1306-1312`). What remains is a *diff log* for display: `TurnDiffTracker` "tracks the net text diff for the current turn from committed apply_patch mutations, without rereading the workspace filesystem" (`codex/codex-rs/core/src/turn_diff_tracker.rs:47-57`); it is not restorable. Separately, `git-utils` can maintain an internal one-commit git baseline (`codex/codex-rs/git-utils/src/baseline.rs:74-91`), but its only production caller is the memories subsystem (`codex/codex-rs/memories/write/src/workspace.rs:16-49`), not workspace undo.

**cline.** Two stories coexist. The user docs say "Cline maintains a shadow Git repository separate from your project's actual Git history. After each tool use ... Cline commits the current state of your files to this shadow repo" (`cline/docs/core-workflows/checkpoints.mdx:17`) and `cline/docs/features/multiroot-workspace.mdx:228` repeats "Checkpoints use a shadow Git repository". The code that ships today does not do that: it creates stash-shaped commits in the *user's* repository via `git stash create` (`cline/sdk/packages/core/src/hooks/checkpoint-hooks.ts:354`), synthesizes a third parent for untracked files (`:349-429`), and stores the result under a private ref `refs/cline/checkpoints/<sessionId>/<runCount>` so `git stash list` stays clean (`:624-640`). A per-session scratch index under the Cline data dir (`:25-49`) is used to build the untracked parent. The VS Code extension and CLI now route restore through the SDK (`cline/apps/vscode/src/sdk/SdkController.ts:1972-2035`, `cline/apps/cli/src/runtime/interactive/session-runtime.ts:820-849`), so the docs describe the older implementation.

**gemini-cli.** A genuine shadow git repository. `GitService` puts it at `storage.getHistoryDir()` (`gemini-cli/packages/core/src/services/gitService.ts:74-76`), which resolves to the global runtime dir plus a project identifier (`gemini-cli/packages/core/src/config/storage.ts:326-330`), documented as `~/.gemini/history/<project_hash>` (`gemini-cli/docs/cli/checkpointing.md:14-17`). Operations run with `GIT_DIR=<history>/.git` and `GIT_WORK_TREE=<projectRoot>` (`gitService.ts:366-377`), i.e. the shadow repo owns the index while the working tree is the real project. The user's `.gitignore` is copied into the shadow repo (`:351-363`), as are `.git/info/exclude` (`:331-349`) and `core.excludesFile` (`:142-171`), so the shadow repo's ignore behavior mirrors the project's. The index is the shadow repo's own `.git/index`.

**opencode.** A separate git object store, not a worktree clone: `gitDirectory = <global data>/snapshot/<projectID>/<hash(worktree)>` (`opencode/packages/core/src/snapshot.ts:107-114`). Git is invoked with explicit `--git-dir` and `--work-tree` (`opencode/packages/core/src/git.ts:388-394`). At creation, the store writes `objects/info/alternates` pointing at the source repo's object database and seeds its index from the source index (`git.ts:499-517`), so it reads the project's existing objects without ever writing to the project's git dir. Captures run against a temporary index that is renamed over the store index (`git.ts:691-744`).

**goose.** No checkpoint/rewind implementation found. Searches for `checkpoint|rewind|snapshot|undo` across `goose/crates` and `goose/documentation` only hit unrelated things (streaming-buffer scan checkpoints, `ToolSnapshot` tool metadata, HuggingFace model snapshots). The docs instead advise manual git discipline: "Commit your code changes early and often. This allows you to rollback any unexpected changes" (`goose/documentation/docs/guides/tips.md:43`), and a blog post recommends automating git commits as an undo stack (`goose/documentation/blog/2025-12-10-stop-ai-agent-unwanted-changes/index.md:16`).

### Q2 · When snapshots are taken, and shell-command changes

**cline.** Once per root-agent run, at the first model iteration, not per tool call and not after edits: `beforeModel` returns early unless `iteration === 1` (`checkpoint-hooks.ts:658-662`), then creates and records a checkpoint (`:686-707`). Because it snapshots the whole worktree (tracked changes via stash plus all untracked non-ignored files via the third parent), shell-command changes *to files inside the workspace* are captured in the next run's snapshot and are reverted when restoring to a later checkpoint. Side effects outside the worktree are not captured. The docs' "after each tool use" (`checkpoints.mdx:17`) no longer matches the code.

**gemini-cli.** Before file-modifying tool calls only: the CLI filters `EDIT_TOOL_NAMES` in `AwaitingApproval` state (`gemini-cli/packages/cli/src/ui/hooks/useGeminiStream.ts:2424-2450`), and `EDIT_TOOL_NAMES` is exactly `replace` and `write_file` (`gemini-cli/packages/core/src/tools/tool-names.ts:167`). The A2A server does the same (`gemini-cli/packages/a2a-server/src/agent/task.ts:756-772`). The docs state it plainly: a snapshot is made "before any file modifications are made by AI-powered tools" (`gemini-cli/docs/cli/checkpointing.md:3`). Shell-command changes are therefore **not** captured; restoring a checkpoint will not undo a `rm`, build output or generated file produced by a shell tool, except that the restore's `git clean -fd` may delete untracked files created later (see Q3).

**opencode.** Per model step, start and end: a start snapshot is forked while the provider request is in flight (`opencode/packages/core/src/session/runner/step.ts:88-91`), and at step end a second capture plus `files()` diff is recorded on the assistant message (`:380-405`). Since the capture is of the whole scoped worktree through a git index, shell-command changes are included exactly like edit-tool changes.

**codex.** No file snapshots. Backtracking reverts persisted conversation turns only (`codex/codex-rs/tui/src/app_backtrack.rs:1-22`), and the app-server `thread/revert` rewrites the persisted thread history (`codex/codex-rs/app-server/src/request_processors/thread_processor.rs:2499-2507`).

**goose.** n/a.

### Q3 · Edge-case handling

| Concern | cline | gemini-cli | opencode |
|---|---|---|---|
| Untracked files | Captured as third parent (`checkpoint-hooks.ts:242-338`); restored only when that parent exists (`checkpoint-restore.ts:337-355`, `:461-471`) | Captured by `git add('.')` (`gitService.ts:397`) and removed on restore by `git clean -fd` (`:415-420`) | Captured up to 2 MiB each (`snapshot.ts:153`); restored per path from the tree (`git.ts:1126-1186`) |
| `.gitignore`d files | Excluded via `--exclude-standard` (`checkpoint-hooks.ts:255`); kept on restore (`checkpoint-restore.test.ts:237`) | Excluded because the shadow repo gets the project's `.gitignore`/exclude files (`gitService.ts:331-363`); `clean -fd` leaves ignored files (integration test `integration-tests/checkpointing.test.ts:157-226`) | Excluded from capture (`snapshot.ts:152`, `git.ts:563-579`); paths outside the restore map are untouched (`snapshot.ts:64-68`) |
| Large / binary files | 64 MiB `ls-files` buffer (`checkpoint-hooks.ts:12`); diff skips blobs over 50 MiB (`checkpoint-diff.ts:13`, `:70-85`) | No size cap found in `gitService.ts` | 2 MiB cap for untracked files (`snapshot.ts:153`); binaries are stored as blobs and diffed as binary stats (`git.ts:1044-1047`) |
| Nested `.git` / submodules | Untracked nested repo kept as gitlink across turns (test `checkpoint-hooks.test.ts:759`) | No special handling found | Embedded repos recorded as gitlinks (`git.ts:588-607`) |
| User's own git state | **Uses it**: private refs, stash objects, `reset --hard`, `update-ref HEAD` (`checkpoint-restore.ts:444-460`) | Isolated shadow repo + shadow gitconfig; user's global config ignored (`gitService.ts:104-130`) | Isolated store; source repo only read for objects/index/ignore rules (`git.ts:499-517`) |
| Symlinks | Git defaults; nothing special found | Git defaults | `core.symlinks = true` (`git.ts:31`) |
| Line endings | Git defaults; tests force `core.autocrlf=false` so results do not depend on the runner's Windows settings (`checkpoint-restore.test.ts:84-94`) | Git defaults | `core.autocrlf = false` in the snapshot store (`git.ts:29`) |

**codex** has no workspace snapshots to evaluate; its `apply_patch` implementation deliberately preserves the target file's line endings (`codex/codex-rs/apply-patch/src/text_file.rs:30-73`, tests `codex/codex-rs/apply-patch/tests/suite/tool.rs:108-180`). **goose** has nothing to evaluate.

### Q4 · Restore semantics

**cline.** Supports partial restore. The VS Code contract has three modes: `"task"`, `"workspace"`, `"taskAndWorkspace"` (`cline/apps/vscode/src/shared/WebviewMessage.ts:21`), mapped to `restore.messages` / `restore.workspace` booleans (`SdkController.ts:1982-1983`), and the CLI offers "Restore chat only" or "Restore chat and workspace" (`cline/apps/cli/src/tui/components/dialogs/checkpoint-confirm.tsx:7-24`). Restoring messages starts a *new* session from the truncated history and stops the old one (`session-versioning-service.ts:307-346`, `session-runtime.ts:850-867`); later turns are gone from the continuation. Workspace restore is transactional: an untracked-inclusive stash preserves the pre-restore worktree and is rolled back if starting the restored session fails (`checkpoint-restore.ts:42-154`, `session-versioning-service.ts:285-288`, `:347-374`). UI: VS Code Restore/Compare on each checkpoint message (`checkpoints.mdx:42-64`), CLI `/undo` picker (`cline/apps/cli/src/tui/commands/slash-command-registry.ts:96-97`).

**gemini-cli.** Both, always together, no partial option: `performRestore` first yields `load_history` (history and client history), then restores files from the commit hash (`gemini-cli/packages/core/src/commands/restore.ts:18-38`). `/restore` is only registered when checkpointing is enabled (`gemini-cli/packages/cli/src/ui/commands/restoreCommand.ts:163-176`), and after restoring it re-proposes the original tool call (`:129-133`; docs `checkpointing.md:24-29`). Later turns are discarded by loading the saved history. A garbage-collected or missing commit produces the explicit "could not be found in your Git repository ... This checkpoint cannot be restored" message (`restore.ts:47-52`).

**opencode.** Staged revert with both scopes and per-file granularity. `stage` computes which files changed after the boundary, restores each to its snapshot at the boundary message's start, and remembers the pre-revert snapshot so `clear` can undo the undo (`opencode/packages/core/src/session/revert.ts:22-76`, `:86-114`). `commit` then truncates the conversation by deleting every message from the boundary onward, including the boundary message (`opencode/packages/core/src/session/projector.ts:1156-1193`). `files: false` gives chat-only revert (`opencode/packages/app/src/session/revert.ts:303`). UI: `/undo`, `/redo`, Ctrl+X then U/R (`opencode/services/site/src/docs/content/cli/tui.mdx:93-95`; keybinds `opencode/packages/tui/src/config/keybind.ts:197-198`).

**codex.** Conversation only. `thread/revert` takes `beforeTurnId` and truncates persisted history; it interrupts an active turn and keeps the thread loaded (`codex/codex-rs/app-server/tests/suite/v2/thread_revert.rs:616-617`). The TUI backtrack flow (Esc, select a previous prompt, Enter) calls it and reopens the prompt in the composer; workspace files are untouched (`codex/codex-rs/tui/src/app_backtrack.rs:1-22`, `codex/codex-rs/tui/src/app/event_dispatch.rs:1069-1110`). Legacy `ThreadRolledBack { num_turns }` is still replayed from old rollouts but is a history-reconstruction concept, not a simple line drop (`codex/codex-rs/thread-store/src/local/rollout_migration/rollback.rs:1-9`).

**goose.** n/a.

### Q5 · Performance numbers, limits, cleanup

**cline.** 64 MiB output buffer for `ls-files` (`checkpoint-hooks.ts:12`); 50 MiB per-blob cap in the compare/diff path (`checkpoint-diff.ts:13`); scratch dirs are reaped after 14 days idle (`checkpoint-hooks.ts:14-19`, `:57-78`); refs and scratch dirs are deleted when a session is deleted (`:437-463`, `cline/sdk/packages/core/src/session/services/persistence-service.ts:604-625`). No repository-size cap was found; the docs warn that very large repos may use significant storage and slow Cline down (`checkpoints.mdx:37`). Snapshot/restore durations are emitted as telemetry (`checkpoint-hooks.ts:550-568`, `session-versioning-service.ts:94-100`). Because objects live in the user's repo, disk is reclaimed only by the user's own `git gc` **[inferred from the use of ordinary git objects]**.

**gemini-cli.** Snapshots are serialized per repo with an in-process path mutex (`gitService.ts:384-394`; test `gitService.test.ts:761`). No size caps, timeouts, or pruning were found in `GitService` or `Storage`; the shadow repo under the global runtime dir and the checkpoint JSONs under the project temp dir have no retention policy that I could find.

**opencode.** Untracked files over 2 MiB are skipped (`snapshot.ts:153`); objects are packed when 2048 loose objects accumulate or 16 packs exist, checked at most every 10 minutes (`git.ts:46-52`, `snapshot.ts:133-143`); command-line argument budget is 24,000 chars on Windows vs 128 KiB elsewhere (`git.ts:46-50`); generated patches are capped at 10 MB (`git.ts:983`, `opencode/packages/core/src/vcs/patch.ts:8`). The perf harness generates fixtures up to 100k tracked and 50k ignored files (`opencode/packages/core/perf/snapshot.ts:30-34`). Snapshot objects are never pruned - packing only compacts - so storage grows with session history **[inferred: `snapshot.ts` and `git.ts` contain pack logic but no delete/prune path]**.

**codex.** No workspace snapshot limits to report. The memories git baseline caps individual files at 10 MiB (`codex/codex-rs/git-utils/src/baseline.rs:21-22`), and the turn diff tracker gives up on a pathological diff after 100 ms and falls back to a coarse diff (`codex/codex-rs/core/src/turn_diff_tracker.rs:15-17`).

**goose.** n/a.

### Q6 · Windows-specific handling

**cline.** All git child processes pass `windowsHide: true` (`checkpoint-hooks.ts:160-162`, `:191-198`, `:211-218`; `checkpoint-restore.ts` uses it throughout, e.g. `:34-35`). The scratch dir is `0700`, with the comment that the mode is a no-op on Windows where the data dir is per-user anyway (`checkpoint-hooks.ts:262-264`). The scratch index is pinned `core.ignorestat=false` and `core.splitIndex=false` because inherited config breaks change detection or scatters files into the user's `.git` (`:169-184`). A stale scratch `index.lock` is deleted and the index rebuilt (`:286-291`). No `core.longpaths` setting and no retry for sharing violations on the user's index were found.

**gemini-cli.** `GIT_CONFIG_SYSTEM` points at `NUL` on Windows (`gemini-cli/packages/core/src/utils/gitUtils.ts:14`, `:70-71`); `getSafeGitEnv` strips inherited `GIT_CONFIG_*`/`GIT_CONFIG_PARAMETERS` and disables prompts (`:16-88`). Path handling resolves real paths, strips `\\?\` prefixes and compares case-insensitively on Windows (`gemini-cli/packages/core/src/utils/paths.ts:421-456`, `:474-518`). No `core.longpaths` setting was found.

**opencode.** The most deliberate Windows handling: the snapshot config sets `core.longpaths = true`, `core.autocrlf = false`, `core.symlinks = true`, `core.fsmonitor = false`, `untrackedCache = true`, `splitIndex = false` (`git.ts:28-40`); the 24,000-char argument budget accounts for the 32,767-character Windows command line (`git.ts:46-50`); the index rename retries three times on a transient sharing violation (`:730-739`); loose-object writes retry on Windows because git exits non-zero when another process is finalizing the same object (`:426-440`).

**codex.** Not applicable to checkpointing, but its git helper distinguishes directory vs file symlinks on Windows when creating symlinks (`codex/codex-rs/git-utils/src/platform.rs:17-34`), and `apply_patch` preserves CRLF line endings (`apply-patch/src/text_file.rs:30-73`).

**goose.** n/a.

### Q7 · Known bugs or issues documented in comments/tests

**cline.** Documented hazards, mostly fixed in code: `core.ignorestat=true` silently freezing snapshot contents across turns (`checkpoint-hooks.ts:169-178`); `core.splitIndex` writing into the user's `.git` (`:179-184`); corrupt scratch index / stale lock recovery (`:286-291`); old two-parent stashes cannot bring untracked files back, so restore deliberately leaves untracked files alone rather than risk unrecoverable deletion (`checkpoint-restore.ts:337-355`, `:461-468`); restore refuses if the branch moved since the checkpoint because `reset --hard` would knock later commits off (`:403-427`); scratch dirs leak unless reaped because sessions may never be explicitly deleted (`checkpoint-hooks.ts:13-19`); nested repos survive only as gitlinks (`checkpoint-hooks.test.ts:759`).

**gemini-cli.** `checkIsRepo` can fail on some git versions such as macOS 2.39.5 and is treated as "not a repo yet" (`gitService.ts:183-187`); the snapshot mutex is in-process only and does not guard a second Gemini process (`gemini-cli/packages/core/src/utils/pathMutex.ts:15-17`); restore runs `git clean -fd`, which deletes untracked non-ignored files created after the snapshot - the integration test explicitly expects a newly created file to be gone (`gemini-cli/integration-tests/checkpointing.test.ts:75-106`) - a real data-loss hazard for user-created files **[inferred from that test's assertions]**. The concurrency interleaving bug is captured by `gitService.test.ts:761`.

**opencode.** Comments name the split-index/`manyFiles` conflict (`git.ts:34-35`), the Windows sharing violation (`:733-735`), the Windows loose-object race (`:426-430`), index recovery when git itself cannot read the index (`:886-914`), and the fact that the snapshot store depends on the source repo's object database through alternates (`:499-508`). No pruning of snapshot objects was found, which is a storage-growth risk rather than a documented bug **[inferred]**.

**codex.** The ghost snapshot feature is removed and only compatibility config remains (`core/src/config/mod.rs:262-269`). `thread/revert` rejects ephemeral and non-paginated threads (`thread_processor.rs:2350-2358`), and legacy rollback replay has subtle turn-boundary rules documented at length (`thread-store/src/local/rollout_migration/rollback.rs:1-9`).

**goose.** None found (no feature).

## 3. Patterns worth copying

1. **Isolated git store, never the user's repo** (gemini-cli, opencode). Opencode's `--git-dir/--work-tree` plus alternates keeps all writes out of the project `.git` while reusing its objects (`opencode/packages/core/src/git.ts:388-394`, `:499-517`); gemini-cli additionally neutralizes global git config (`gemini-cli/packages/core/src/services/gitService.ts:104-130`).
2. **Temporary index with atomic rename** (opencode, `git.ts:691-744`). It avoids `index.lock` contention, tolerates killed writers, and is the cleanest Windows-safe pattern I saw.
3. **Snapshot everything, not just edit tools.** Opencode captures the whole worktree per step (`step.ts:88-91`, `:380-405`), which is the only approach here that recovers shell-made file changes. Cline's per-run stash gets the same coverage one turn later.
4. **Explicit opt-in and explicit warnings.** Gemini's checkpointing is disabled by default (`gemini-cli/docs/cli/checkpointing.md:39-40`); Cline's CLI enables it by default (`cline/apps/cli/src/runtime/defaults.ts:17-24`); the Cline CLI dialog warns "This runs git reset --hard and git clean -fd in the workspace" before a workspace restore (`checkpoint-confirm.tsx:104-108`).
5. **Recovery snapshot before destructive restore** (cline, `checkpoint-restore.ts:42-154`). It turns a failed restore into a rollback instead of data loss.
6. **Partial restore modes** (cline, `WebviewMessage.ts:21`; opencode per-file restore, `snapshot.ts:35-38`). Users often want chat-only or files-only, and content-addressed trees make per-file revert cheap.

## 4. Pitfalls / risks, especially Windows

- **Touching the user's git state.** Cline's current approach runs `reset --hard`, `clean -fd` and `update-ref HEAD` in the user's repo. It guards branch movement with a compare-and-swap (`checkpoint-restore.ts:439-457`), but it can still race the user's own git processes on `index.lock`, and snapshots keep objects alive in the user's object store until they gc. On Windows, file locks from an open editor or git process make this more likely to fail.
- **`git clean -fd` deletes user files.** Gemini's restore does this unconditionally (`gitService.ts:419`) and its test asserts that a file created after the checkpoint is gone (`integration-tests/checkpointing.test.ts:75-106`). Cline only cleans when the checkpoint captured untracked files and deliberately leaves them otherwise (`checkpoint-restore.ts:461-471`).
- **Ignored files are outside every undo system.** All implementations exclude `.gitignore`d paths, so `node_modules`, build output, `.env` or generated files changed by shell commands survive a "rewind" - correct for safety, surprising for users.
- **Line endings.** Snapshot stores that inherit the user's `core.autocrlf` can restore different bytes than were captured. Opencode pins `autocrlf=false` (`git.ts:29`); Cline's tests sidestep the issue by forcing it off (`checkpoint-restore.test.ts:84-94`). A Windows-first agent should pin it.
- **Long paths.** Only opencode sets `core.longpaths=true` (`git.ts:30`). Deep Windows workspaces can otherwise fail with `MAX_PATH` errors **[inferred]**.
- **Symlinks/junctions.** Windows may lack symlink privileges; a restore that recreates symlinks can fail or materialize plain files. Opencode requests `core.symlinks=true` (`git.ts:31`), Codex has explicit Windows symlink handling (`git-utils/src/platform.rs:17-34`), but I found no test of symlinked workspace entries for any checkpoint implementation.
- **Nested repositories.** Only gitlink metadata is captured; contents of nested repos are not restorable (Cline test `checkpoint-hooks.test.ts:759`; Opencode `git.ts:588-607`).
- **Concurrency.** Gemini's mutex is per process (`pathMutex.ts:15-17`); Cline's scratch index is per session but the user's index is shared. Two agent instances in one workspace can interleave.
- **Unbounded storage.** None of the four implementations has a user-visible retention policy for snapshot objects; Cline and Opencode rely on packing or the user's git gc, Gemini has no pruning at all.

## 5. Recommendation for WindAgent (opinion)

Keep per-turn changesets for edit-tool changes, but add a **workspace-level git snapshot around every turn**, not just around edit tools, so shell-command file changes are recoverable. Concretely:

- Use an **isolated snapshot store per project** under WindAgent's data dir (opencode's layout), invoked with explicit `--git-dir/--work-tree` and a **temporary `GIT_INDEX_FILE` renamed atomically** (`opencode/packages/core/src/git.ts:691-744`). Never run `reset --hard`/`clean` in the user's repo.
- Pin Windows-safe config: `core.longpaths=true`, `core.autocrlf=false`, `core.symlinks` decided explicitly, `core.fsmonitor=false`, `splitIndex=false`, `untrackedCache=true` (`git.ts:28-40`).
- Capture at turn start and turn end, diff to a per-turn changeset, and keep tree IDs on the turn record (opencode, `step.ts:88-91`, `:380-405`). This subsumes WindAgent's existing per-turn changesets and adds shell coverage.
- Offer restore modes: **files only**, **chat only**, **both** (cline pattern), plus per-file selection (opencode). Before a destructive restore, take a recovery snapshot and roll back if the restore fails (cline, `checkpoint-restore.ts:42-154`).
- Always warn: command side effects outside tracked files (installed packages, services, network calls, files outside the workspace, ignored files) cannot be undone. The Cline dialog's `reset --hard`/`clean -fd` warning (`checkpoint-confirm.tsx:104-108`) is the right level of explicitness.
- Bound it: skip untracked files over a configurable size, pack objects periodically, and add a retention policy (delete snapshots for sessions older than N days) - the surveyed tools mostly punt on this and grow forever.

I did not check browser UI code paths beyond the restore dialogs, and I could not run tests to confirm concurrency or Windows-lock behavior; those findings come from comments and test names. The biggest risk is treating a file-level rewind as a full undo: shell commands and ignored files will not come back.
