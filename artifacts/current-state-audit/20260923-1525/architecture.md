# Architecture evidence map

Entry points:
- `apps/cli/src/lib.rs:425-620`: CLI command dispatch. Chat enters an in-process runtime (`apps/cli/src/commands/chat.rs:515`); control enters pipe client (`apps/cli/src/commands/control.rs:81`).
- `apps/host/src/lib.rs:89-166`: host opens `WindRuntime`, creates `RuntimeControl` and named-pipe server, then accepts peers.
- `apps/desktop-app/ui/app.js:419-446` → `apps/desktop-app/src/main.rs:129-155` → `apps/desktop-app/src/core.rs:539-568` → `apps/desktop/src/plane.rs:120-147` → host pipe.
- `services/router/wind-router/src/main.rs`: separate HTTP router service. No standalone web UI entry point found.

Execution boundary:
- `runtime/wind-runtime/src/control/handler.rs:240-317`: task create and execute semantics.
- `runtime/wind-runtime/src/control/handler/request_support.rs:46-55`: explicit execution predicate.
- `runtime/wind-runtime/src/control/handler.rs:321-365`: durable acceptance then worker spawn.
- `runtime/wind-runtime/src/control/execution.rs:179-278`: claim, heartbeat, coding loop, terminal delivery.
- `runtime/wind-runtime/src/facade/agents.rs:396-426`: delegates accepted coding to the loop.
- `runtime/wind-runtime/src/composition/tooling.rs:273-345`: tool pipeline, policy, sandbox, dispatch, verifier.
- `runtime/wind-runtime/src/composition/providers.rs:170-210,252-280`: provider adapter/config and gateway policy.

External boundaries:
- `runtime/wind-runtime/src/composition/integrations.rs:218-268`: configured process plugins, not automatic registration from crate presence.
- `integrations/wind-integration-browser/src/backend.rs:107`: browser port; fixture implementation at `fixture.rs:199`.
- `integrations/wind-integration-desktop/src/bridge.rs:151`: desktop port; fixture at `fixture.rs:234`.
- `integrations/capture/src/native/mod.rs:69-106`: FFmpeg media segment; `media/mod.rs:134-148` supplies synthetic video/tone.
- `platform/wind-platform/src/os/windows/sandbox.rs:76-103` and `launcher.rs:494-529`: AppContainer setup and process launch, real enforcement untested here.

Durability: SQLite-backed session/turn/execution and event state appear in runtime composition and agent facade. An accepted operation survives client disconnection by design; replay behavior around real external effects remains an acceptance concern (`runtime/wind-runtime/src/composition/recovery.rs:139-197`).
