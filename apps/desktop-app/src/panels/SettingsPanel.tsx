/**
 * Settings: effective configuration, integrations and diagnostics. Ported from
 * `ui/commands.js:181-216`, `ui/app.js:216-249`, `ui/panels.js:181-218` and the
 * `#tab-settings` markup at `ui/index.html:179-212`.
 */
import { useEffect, useState } from "react";
import { call } from "../lib/invoke";
import { useDesktop } from "../lib/desktop";
import { LOG_TAIL_LINES, dependencySummary, orUnknown } from "../lib/format";
import { JsonBlock, KeyValue, Muted, Subhead } from "../components/atoms";
import { IntegrationsPanel } from "../components/views";
import { IconSettings, IconShield, IconActivity } from "../components/icons";
import type { DiagnosticBundle, IntegrationsView, PrivacyMode, SettingsSnapshot } from "../bindings";

const PRIVACY_MODES: readonly PrivacyMode[] = ["local_only", "provider_allowed"];

export function SettingsPanel() {
  const { note, setNote, fail, refreshOnboarding } = useDesktop();
  const [snapshot, setSnapshot] = useState<SettingsSnapshot | null>(null);
  const [integrations, setIntegrations] = useState<IntegrationsView | null>(null);
  const [bundle, setBundle] = useState<DiagnosticBundle | null>(null);
  const [privacy, setPrivacy] = useState<PrivacyMode>("local_only");

  async function refresh() {
    try {
      const next = await call("settings_snapshot");
      setSnapshot(next);
      setPrivacy(next.privacy_mode);
    } catch (cause) {
      fail("settings", cause);
    }
  }

  useEffect(() => {
    void refresh();
    void (async () => {
      try {
        setIntegrations(await call("integration_status"));
      } catch (cause) {
        fail("integrations", cause);
      }
    })();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fail]);

  return (
    <section id="tab-settings" data-panel="settings">
      <div className="page-head">
        <h2>Settings</h2>
        <Muted>Effective configuration, integrations and diagnostics.</Muted>
      </div>

      <div className="studio-grid">
        <div className="studio-col-main">
          {/* Card: Effective Settings */}
          <div className="panel" style={{ marginTop: 0 }}>
            <div className="panel-head">
              <IconSettings style={{ color: "var(--accent)" }} />
              <h2>Effective settings</h2>
              {snapshot ? (
                <span className="badge ok" style={{ marginLeft: "auto" }}>
                  {snapshot.channel}
                </span>
              ) : null}
            </div>
            {snapshot ? (
              <dl id="settings-list">
                {[
                  ["channel", snapshot.channel],
                  ["badge", snapshot.badge],
                  ["app version", snapshot.app_version],
                  ["build digest", snapshot.build_digest],
                  ["workspace", snapshot.workspace_root],
                  ["model", snapshot.model],
                  ["budget (USD)", snapshot.budget_usd],
                  ["recording profile", snapshot.recording_profile],
                  ["config revision", snapshot.config_revision],
                  ["host", snapshot.host.note],
                  ["router", snapshot.router.note],
                  ["tool policy", JSON.stringify(snapshot.tool_policy)],
                ].map(([label, value]) => (
                  <div key={String(label)}>
                    <dt>{label}</dt>
                    <dd>{value == null ? "-" : String(value)}</dd>
                  </div>
                ))}
              </dl>
            ) : (
              <Muted>Loading the effective settings…</Muted>
            )}

            <div className="row" style={{ marginTop: 18, paddingTop: 14, borderTop: "1px solid var(--line)" }}>
              <label htmlFor="privacy-input">Privacy</label>
              <select
                id="privacy-input"
                value={privacy}
                onChange={(event) => setPrivacy(event.target.value as PrivacyMode)}
              >
                {PRIVACY_MODES.map((mode) => (
                  <option key={mode} value={mode}>
                    {mode}
                  </option>
                ))}
              </select>
              <button
                className="primary"
                onClick={() =>
                  void (async () => {
                    try {
                      const saved = await call("set_privacy_mode", { privacyMode: privacy });
                      setPrivacy(saved.privacy_mode);
                      setNote(`privacy mode saved: ${saved.privacy_mode}`);
                      await refresh();
                    } catch (cause) {
                      fail("privacy mode", cause);
                    }
                  })()
                }
              >
                Save
              </button>
            </div>
          </div>

          {/* Card: Integrations */}
          <div className="panel">
            <div className="panel-head">
              <IconActivity style={{ color: "var(--accent)" }} />
              <h2>Integrations</h2>
            </div>
            <div id="integrations-panel">
              {integrations ? (
                <IntegrationsPanel view={integrations} />
              ) : (
                <Muted>Reading integration status…</Muted>
              )}
            </div>
          </div>
        </div>

        <div className="studio-col-side">
          {/* Card: Diagnostics */}
          <div className="panel" style={{ marginTop: 0 }}>
            <div className="panel-head">
              <IconShield style={{ color: "var(--accent)" }} />
              <h2>Diagnostics</h2>
            </div>
            <div className="row" style={{ gap: 8 }}>
              <button
                className="primary"
                onClick={() =>
                  void (async () => {
                    try {
                      const next = await call("diagnostic_export");
                      setBundle(next);
                      setNote(
                        `diagnostics exported (${next.redactions} redaction(s)); host log lines: ${next.host_log_tail.length}`,
                      );
                    } catch (cause) {
                      fail("diagnostics", cause);
                    }
                  })()
                }
              >
                Export diagnostics
              </button>
              <button
                className="danger"
                onClick={() =>
                  void (async () => {
                    if (!window.confirm("Stop the host this app started? Running tasks stop.")) return;
                    try {
                      const stopped = await call("stop_host");
                      setNote(
                        stopped ? "host stopped" : "no host was started by this app instance",
                      );
                      await refreshOnboarding();
                    } catch (cause) {
                      fail("stop host", cause);
                    }
                  })()
                }
              >
                Stop host
              </button>
            </div>
            {note ? (
              <span className="muted" id="settings-note" style={{ display: "block", marginTop: 8, color: "var(--accent)" }}>
                {note}
              </span>
            ) : null}
            <div id="diagnostics-body" style={{ marginTop: 14 }}>
              {bundle ? <Diagnostics bundle={bundle} /> : <p className="muted">Click "Export diagnostics" to capture a telemetry bundle and host log tail.</p>}
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}

/** `ui/panels.js:181-218`. */
function Diagnostics({ bundle }: { bundle: DiagnosticBundle }) {
  const host = bundle.host;
  const shown = bundle.host_log_tail.slice(-LOG_TAIL_LINES);
  const dropped = bundle.host_log_tail.length - shown.length;
  return (
    <>
      <Subhead>Bundle</Subhead>
      {[
        ["app version", bundle.app_version],
        ["build digest", bundle.build_digest],
        ["channel", bundle.channel],
        ["generated at", bundle.generated_at],
        ["workspace root", bundle.workspace_root],
        ["host status", host.reachable ? "reachable" : "not reachable"],
        ["host pid", host.pid],
        ["host generation", host.generation],
        ["host schema version", host.schema_version],
        ["host spawned by app", host.spawned_by_app ? "yes" : "no"],
        ["host emergency stopped", host.emergency_stopped ? "yes" : "no"],
        ["host note", host.note],
        ["dependencies", dependencySummary(bundle.dependencies)],
        ["redactions", bundle.redactions],
      ].map(([label, value]) => (
        <KeyValue key={String(label)} label={String(label)} value={orUnknown(value)} />
      ))}
      <Subhead>Doctor</Subhead>
      <JsonBlock value={bundle.doctor} fallback="unknown" />
      <Subhead>Settings</Subhead>
      <JsonBlock value={bundle.settings} fallback="unknown" />
      <Subhead>Host log tail</Subhead>
      {dropped > 0 ? (
        <Muted>{`${dropped} earlier line(s) dropped; showing the last ${shown.length}`}</Muted>
      ) : null}
      <pre>{shown.length ? shown.join("\n") : "no host log lines were captured"}</pre>
      {bundle.note ? <Muted>{bundle.note}</Muted> : null}
    </>
  );
}
