# Findings

## F-01 — Critical: COURSE cannot meet its real-app acceptance

Observed: baseline ships only deterministic fixture browser and desktop backends. Repository documentation explicitly says CDP/Playwright and UI Automation are follow-up work.

Impact: no evidence that WindAgent can manipulate Edge or VS Code, recover their state, or produce the required recorded lesson.

## F-02 — Critical: FILM pipeline is unimplemented in the audited baseline

Observed: no Meshy, Blender, or VS Code integration source was found; Unreal and Unity source use fixture bridges and declare real editor testing `NOT_RUN`.

Impact: no evidence of a paid-asset-safe Meshy flow, `.blend` reopen, Unreal Level Sequence/render, or final MP4.

## F-03 — High: Task control does not dispatch a coding goal

Observed: `TaskStart` calls the session lifecycle only. `CodingLoop` is reached through `AgentFacade::coding_task`, whose observed callers are CLI commands.

Impact: lifecycle tests passing does not establish desktop/control goal → worker/model/tool execution.

## F-04 — High: Recording is not native video capture

Observed: capture uses `InMemorySegmentStore` and a private `WSEG` framing container. Compatibility documentation calls WGC, WASAPI and fMP4 fixture/CONTRACT work.

Impact: no actual 1080p60 cadence, audio, standard media muxing, persistence, crash recovery, `ffprobe`, or decoder evidence.

## F-05 — Medium: Provider acceptance remains unproven

Observed: static catalog contains `kira` model entries, but no live bounded provider run was performed; plan-required xKiro account/model/price/quota evidence is absent.

Impact: budget and model availability cannot be accepted.

## F-06 — Medium: Whole-workspace test status is unknown

Observed: `cargo test --workspace --locked` exceeded 64 seconds before reporting a final exit code. It is deliberately not counted as passing.

Impact: the verified test count is 59 targeted tests, not the historical 168 reported by the baseline artifact.
