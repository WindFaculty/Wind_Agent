# Computer Action API contract

**Capabilities:** `computer.observe`, `computer.act`. **Owner:** Desktop
Broker. **Status:** target contract for P09/P11; live Windows control is not
presently proven.

The model may choose a typed action from an observation. Every action still
passes policy and the Desktop Broker before an OS input adapter can apply it.
The model never receives a Win32 handle or direct input API.

## Observation

```rust
struct ComputerObservation {
    observation_id: ObservationId,
    captured_at: Timestamp,
    target: WindowRef,
    frame: ImageRef,
    viewport: Rect,
    display_scale: DisplayScale,
    active_window: SafeWindowSummary,
    cursor: Option<Point>,
}
```

The capture target is an explicitly selected, authorized window or display.
Protected surfaces, UAC prompts, and denied windows are not observable through
this capability. The frame and window identity are scoped to the mission and
are not a general desktop screenshot API.

## Action schema

```rust
enum ComputerAction {
    Click { point: Point },
    DoubleClick { point: Point },
    Move { point: Point },
    Scroll { delta_x: i32, delta_y: i32 },
    Type { text: BoundedText },
    Key { key: KeyCode },
    Hotkey { keys: BoundedNonEmptyList<KeyCode> },
    Wait { duration_ms: u32 },
}

struct ComputerActionRequest {
    request_id: RequestId,
    observation_id: ObservationId,
    target: WindowRef,
    action: ComputerAction,
}
```

Points are in the observation's viewport coordinate space. Before execution,
the broker verifies the observation is current, the target is still the
expected window, the point is in bounds, the window is allowed and focused,
and the action is permitted. Stale frames, focus changes, window movement,
DPI changes, and display changes require a new observation or fail closed.

Actions are serialized and bounded by per-action size/time limits and a hard
per-mission action budget. Each result contains an effect receipt and requires
a fresh observation before the next model decision. An emergency stop cancels
pending actions and prevents new dispatch until the user resumes control.

## Authorization

`computer.observe` and `computer.act` are distinct capabilities. Policy can
deny sensitive windows, protected UI, or action classes and can require
approval for higher-risk input. Browser actions may be routed to the
Browser Broker when a browser session is the authorized target; they do not
bypass policy because they originate from a vision model.

## Current state

The P00 audit found fixture implementations for browser and desktop interfaces,
not a registered real Windows desktop bridge. P09 defines the action schema
and decider flow; P10/P11 supply real browser/window adapters and Windows
acceptance. Fixture success is not computer-use acceptance.

