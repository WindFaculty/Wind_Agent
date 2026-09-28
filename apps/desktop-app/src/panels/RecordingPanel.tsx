/**
 * Recording: what the host actually offers for capture, and what it does not.
 *
 * The honest finding this panel is built around, in one paragraph so the next
 * reader does not have to re-derive it: a `capture.*` control path **does**
 * exist in the protocol, and it is fully wired end to end --
 * `ControlMethod::IntegrationDispatch` (`runtime/wind-runtime/src/control/handler.rs:243`)
 * dispatches to `IntegrationRuntime::dispatch`
 * (`runtime/wind-runtime/src/composition/integrations.rs:380`), and the capture
 * plugin publishes `capture.start|pause|resume|stop|status|marker`
 * (`features/recording/wind-capture/src/adapter.rs:23-30`). What is missing is
 * the last hop: `apps/desktop-app/src/main.rs:460-499` registers no command
 * that can reach `integration_dispatch`, and `ControlClient::integration_dispatch`
 * (`runtime/wind-runtime/src/control/client.rs:483`) has no caller on this side.
 * So this panel dispatches nothing, and says so on screen.
 *
 * What it *can* do honestly is report the one thing the host really publishes
 * about capture: the `capture` entry of `integration_status`. That is a live
 * read, not a fixture, so the panel can say the capability is HEALTHY, or
 * DEGRADED, or UNAVAILABLE **with the host's own reason string** -- which is
 * exactly the message an operator needs (`config/integrations.toml:34-39`: the
 * plugin has no sha256 pin, so `prepare_plugin` fails closed and the capability
 * reads UNAVAILABLE; that reason text is the diagnosis).
 *
 * The quality profile is the one real control on this tab, because
 * `set_recording_profile` is already a registered command (`main.rs:327`) over a
 * value the core validates against `RecordingProfileChoice::as_str`
 * (`core.rs:252-267`). It is a *shell* setting and is labelled as one: the
 * capture plugin's own `profile` argument is a different enum
 * (`efficient` / `balanced` / `quality`, `adapter.rs:60-226`) that nothing on
 * this path ever forwards it to, and the panel says so rather than implying the
 * two are the same setting.
 */
import { useEffect, useState } from "react";
import { call } from "../lib/invoke";
import { useDesktop } from "../lib/desktop";
import { orUnknown } from "../lib/format";
import { Badge, Muted, Subhead } from "../components/atoms";
import { IconActivity, IconShield } from "../components/icons";
import type { IntegrationsView, RecordingProfile } from "../bindings";

/** The capability the gate routes a capture tool by (`integrations.rs:390-393`). */
const CAPTURE = "capture";

/** The three values `AppCore::set_recording_profile` accepts (`core.rs:253-257`). */
const PROFILES: readonly RecordingProfile[] = ["1080p60", "1600p60", "720p30"];

/**
 * What the capture adapter declares, in `CAPTURE_OPERATIONS`
 * (`features/recording/wind-capture/src/adapter.rs:23-30`).
 *
 * This is the *adapter's* declaration, never a host report. The host's own list
 * is `supported_operations` and it is empty until the plugin actually launches
 * (`integrations.rs:313-326` gives an UNAVAILABLE capability an empty `tools`),
 * so the two are rendered in different places and never merged.
 */
const CAPTURE_OPERATIONS = [
  "capture.start",
  "capture.pause",
  "capture.resume",
  "capture.stop",
  "capture.status",
  "capture.marker",
] as const;

/**
 * The three target kinds `capture.start` accepts, each with what the wire can
 * and cannot express about it.
 *
 * Rendered as a table, not a picker, on purpose. A `region` control here would
 * have to mean something the wire cannot say: `capture.start`'s input schema
 * carries `target_id` / `target_kind` / `title` and no rectangle at all
 * (`adapter.rs:54-67`), and `CaptureTarget` is exactly those three fields
 * (`features/recording/wind-capture/src/control/recording.rs:90-94`). A disabled
 * picker would still look like something you can turn on, and the honest
 * statement is the one in the table.
 */
const TARGET_KINDS: readonly { kind: string; means: string; gap: string | null }[] = [
  {
    kind: "monitor",
    means: "a whole display. The adapter's own default target id is monitor-1.",
    gap: null,
  },
  {
    kind: "window",
    means: "one window, named by the HWND the caller supplies.",
    gap:
      "the wire carries target_id as a bare string and nothing parses it into a handle, " +
      "and the crate's own matrix has the window path NOT_RUN on real hardware " +
      "(wind-capture/compatibility.md:10).",
  },
  {
    kind: "region",
    means:
      "a crop of the item that was captured, in that item's own coordinates " +
      "(wind-capture/compatibility.md:41-51).",
    gap:
      "capture.start carries no rectangle argument, so a region picked here could not " +
      "mean what it says. A rect crossing monitors is rejected outright by the crate. " +
      "No region control is offered.",
  },
];

export function RecordingPanel() {
  const { onboarding, fail } = useDesktop();
  const [integrations, setIntegrations] = useState<IntegrationsView | null>(null);
  const [profile, setProfile] = useState<RecordingProfile>("1080p60");
  const [saved, setSaved] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const next = await call("integration_status");
        if (!cancelled) setIntegrations(next);
      } catch (cause) {
        if (!cancelled) fail("recording", cause);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [fail]);

  // Seeded from the host, but only when it is one of the three the core
  // accepts. A settings file edited by hand can hold anything, and a select
  // silently showing the wrong option is worse than showing the default.
  const persisted = onboarding?.recording_profile;
  useEffect(() => {
    if (persisted && (PROFILES as readonly string[]).includes(persisted)) {
      setProfile(persisted as RecordingProfile);
    }
  }, [persisted]);

  /**
   * A capability can be absent from the list entirely (not configured) or
   * present and unhealthy. Both are rendered, and neither is collapsed into
   * "no capture": `available: false` means the *view* could not be read
   * (`core/onboarding.rs:260-266`), which is a third fact again.
   */
  const capture = integrations?.integrations.find((entry) => entry.capability === CAPTURE) ?? null;
  const unread = integrations !== null && !integrations.available;

  async function saveProfile() {
    if (busy) return;
    setBusy(true);
    try {
      const answer = await call("set_recording_profile", { profile });
      setProfile(answer.recording_profile as RecordingProfile);
      setSaved(`saved: ${answer.recording_profile}`);
    } catch (cause) {
      fail("recording profile", cause);
    } finally {
      setBusy(false);
    }
  }

  return (
    <section id="tab-recording" data-panel="recording">
      <div className="page-head">
        <h2>Recording</h2>
        <Muted>What the host publishes for capture, and what it cannot yet be told to do.</Muted>
      </div>

      <div className="studio-grid">
        <div className="studio-col-main">
          {/* Card: the one capture fact the host really publishes. */}
          <div className="panel" style={{ marginTop: 0 }}>
            <div className="panel-head">
              <IconActivity style={{ color: "var(--accent)" }} />
              <h2>Capture capability</h2>
              {capture ? <Badge state={capture.health} /> : null}
            </div>

            {integrations === null ? (
              <Muted id="recording-loading">Reading the capture capability…</Muted>
            ) : unread ? (
              /* An unread capability list is not an empty one: the panel must not
                 read as "this host has no capture" when it never found out. */
              <Muted id="recording-unread">
                {`${integrations.note} The capture capability state is unknown, not absent.`}
              </Muted>
            ) : capture === null ? (
              <Muted id="recording-absent">
                {`The host configured no "${CAPTURE}" capability. Capture control needs one: the gate routes a tool by its capability prefix (composition/integrations.rs:390-393).`}
              </Muted>
            ) : (
              <>
                <dl id="recording-capability">
                  {[
                    ["integration id", capture.integration_id],
                    ["capability", capture.capability],
                    ["version", capture.version],
                    // The host's own words, and the only actionable part of a
                    // failure: a reason an operator cannot act on is not one.
                    // `orUnknown` keeps an absent value off the screen.
                    ["reason", capture.degraded_reason],
                  ].map(([label, value]) => (
                    <div key={String(label)}>
                      <dt>{label}</dt>
                      <dd>{orUnknown(value)}</dd>
                    </div>
                  ))}
                </dl>

                <Subhead>Operations the host published</Subhead>
                {capture.supported_operations.length === 0 ? (
                  /* An UNAVAILABLE capability carries an empty tool list by
                     construction (composition/integrations.rs:323), so "none
                     published" is a fact with a cause, not an absence. */
                  <Muted id="recording-no-tools">
                    {`The host published no capture operation for "${capture.integration_id}". ${
                      capture.degraded_reason ?? "The capability is present but not running."
                    }`}
                  </Muted>
                ) : (
                  <ul className="events" id="recording-operations">
                    {capture.supported_operations.map((operation) => (
                      <li key={operation} className="mono">
                        {operation}
                      </li>
                    ))}
                  </ul>
                )}
              </>
            )}
          </div>

          {/* Card: the target kinds, as facts rather than as a picker. */}
          <div className="panel">
            <div className="panel-head">
              <h2>Targets</h2>
            </div>
            <Muted>
              {`capture.start accepts exactly these three target kinds, and no others. Nothing in this shell can send one, so they are described rather than offered.`}
            </Muted>
            <ul className="events" id="recording-targets">
              {TARGET_KINDS.map((entry) => (
                <li key={entry.kind}>
                  <span className="mono">{entry.kind}</span> — {entry.means}
                  {entry.gap ? <span className="muted"> {entry.gap}</span> : null}
                </li>
              ))}
            </ul>
          </div>
        </div>

        <div className="studio-col-side">
          {/* Card: the one real write on this tab. */}
          <div className="panel" style={{ marginTop: 0 }}>
            <div className="panel-head">
              <h2>Quality profile</h2>
            </div>
            <div className="row">
              <label htmlFor="recording-profile">Profile</label>
              <select
                id="recording-profile"
                value={profile}
                onChange={(event) => setProfile(event.target.value as RecordingProfile)}
              >
                {PROFILES.map((value) => (
                  <option key={value} value={value}>
                    {value}
                  </option>
                ))}
              </select>
              <button className="primary" id="recording-profile-save" disabled={busy} onClick={() => void saveProfile()}>
                Save
              </button>
            </div>
            {/* The confirmation a persist affordance owes the user: the select
                also holds the draft, so it alone cannot say "saved". */}
            {saved ? (
              <Muted id="recording-profile-saved" style={{ color: "var(--accent)" }}>
                {saved}
              </Muted>
            ) : null}
            <Muted id="recording-profile-note">
              {`Saved to the desktop settings and read back by Setup and Settings. The capture plugin takes a different profile enum (efficient / balanced / quality), and no command on this path forwards this value to it.`}
            </Muted>
          </div>

          {/* Card: the gap, named. */}
          <div className="panel">
            <div className="panel-head">
              <IconShield style={{ color: "var(--accent)" }} />
              <h2>Not exposed by this shell</h2>
            </div>
            <Muted id="recording-gap">
              {`This app registers no command that can dispatch a capture operation, so Start / Pause / Resume / Stop are not shown. The host control method that would carry them is integration_dispatch.`}
            </Muted>
            <Subhead>What a dispatch would carry</Subhead>
            <ul className="events" id="recording-declared">
              {CAPTURE_OPERATIONS.map((operation) => (
                <li key={operation} className="mono">
                  {operation}
                </li>
              ))}
            </ul>
            <Subhead>What a status read would return</Subhead>
            <Muted>
              {`capture.status answers with state, total_frames, dropped_frames and segments only (wind-capture/src/adapter.rs:84-95). It publishes no audio route, no target list and no output directory, so this tab shows none rather than an empty list of them.`}
            </Muted>
          </div>
        </div>
      </div>
    </section>
  );
}
