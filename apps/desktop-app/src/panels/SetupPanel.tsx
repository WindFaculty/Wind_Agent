/**
 * Setup: workspace, model, budget, credential, recording profile, host process
 * and the dependency probe. Ported from `ui/app.js:34-139` and the `#tab-setup`
 * markup at `ui/index.html:37-86`.
 */
import { useEffect, useState } from "react";
import { call } from "../lib/invoke";
import { useDesktop } from "../lib/desktop";
import { dependencySummary } from "../lib/format";
import { DependencyTable } from "../components/views";
import { Muted } from "../components/atoms";
import {
  IconFolder,
  IconCpu,
  IconKey,
  IconActivity,
  IconShield,
} from "../components/icons";
import type { DependencyReport, RecordingProfile } from "../bindings";

const RECORDING_PROFILES: readonly RecordingProfile[] = ["1080p60", "1600p60", "720p30"];

export function SetupPanel() {
  const { onboarding, note, setNote, fail, refreshStatus, refreshOnboarding } = useDesktop();
  const [workspace, setWorkspace] = useState("");
  const [model, setModel] = useState("");
  const [budget, setBudget] = useState("");
  const [secret, setSecret] = useState("");
  const [profile, setProfile] = useState<RecordingProfile>("1080p60");
  const [probe, setProbe] = useState<DependencyReport | null>(null);
  const [depsNote, setDepsNote] = useState("");

  // The onboarding snapshot is the source of truth for these fields; seeding
  // from it once per snapshot keeps the inputs from clobbering a half-typed
  // value on every poll tick.
  useEffect(() => {
    if (!onboarding) return;
    setWorkspace(onboarding.workspace_root ?? "");
    setModel(onboarding.model);
    setBudget(String(onboarding.budget_usd));
    if (onboarding.recording_profile) {
      setProfile(onboarding.recording_profile as RecordingProfile);
    }
  }, [onboarding]);

  async function guard(work: () => Promise<void>, label: string) {
    try {
      await work();
    } catch (cause) {
      fail(label, cause);
    }
  }

  // Derive onboarding step completions for the visual progress stepper
  const hasWorkspace = Boolean(onboarding?.workspace_root && onboarding.workspace_valid);
  const hasCredential = Boolean(onboarding?.credential.present);
  const hasModel = Boolean(onboarding?.model && onboarding.budget_usd > 0);
  const isHostUp = Boolean(onboarding?.host.reachable);
  const isReady = onboarding?.state === "READY";

  return (
    <section id="tab-setup" data-panel="setup">
      <div className="page-head">
        <h2>Setup</h2>
        <Muted>Workspace, model, budget, credentials and the host process.</Muted>
      </div>

      {/* Onboarding Visual Stepper */}
      <div className="stepper" aria-label="Onboarding Progress">
        <div className={`step-chip ${hasWorkspace ? "done" : "active"}`}>
          <span className="step-chip-num">{hasWorkspace ? "✓" : "1"}</span>
          <span>Workspace</span>
        </div>
        <div className={`step-chip ${probe ? "done" : hasWorkspace ? "active" : ""}`}>
          <span className="step-chip-num">{probe ? "✓" : "2"}</span>
          <span>Dependencies</span>
        </div>
        <div className={`step-chip ${hasCredential ? "done" : hasWorkspace ? "active" : ""}`}>
          <span className="step-chip-num">{hasCredential ? "✓" : "3"}</span>
          <span>Provider Key</span>
        </div>
        <div className={`step-chip ${hasModel ? "done" : hasCredential ? "active" : ""}`}>
          <span className="step-chip-num">{hasModel ? "✓" : "4"}</span>
          <span>Model &amp; Budget</span>
        </div>
        <div className={`step-chip ${isReady ? "done" : isHostUp ? "active" : ""}`}>
          <span className="step-chip-num">{isReady ? "✓" : "5"}</span>
          <span>Ready</span>
        </div>
      </div>

      <div className="studio-grid">
        {/* Left Column: Configuration Forms */}
        <div className="studio-col-main">
          {/* Card 1: Workspace */}
          <div className="panel" style={{ marginTop: 0 }}>
            <div className="panel-head">
              <IconFolder style={{ color: "var(--accent)" }} />
              <h2>Workspace &amp; Target Directory</h2>
              <span className={`badge ${hasWorkspace ? "ok" : "warn"}`}>
                {hasWorkspace ? "Configured" : "Required"}
              </span>
            </div>
            <div className="row">
              <label htmlFor="workspace-input">Workspace</label>
              <input
                id="workspace-input"
                type="text"
                placeholder="D:\code_ca_nhan\some-project"
                value={workspace}
                onChange={(event) => setWorkspace(event.target.value)}
              />
              <button
                className="primary"
                onClick={() =>
                  void guard(async () => {
                    setNote(null);
                    await call("set_workspace", { path: workspace });
                    await refreshOnboarding();
                    await refreshStatus();
                  }, "workspace")
                }
              >
                Use workspace
              </button>
            </div>
            <Muted>
              Root directory containing project repositories, files, and git index.
            </Muted>
          </div>

          {/* Card 2: Model & Budget */}
          <div className="panel">
            <div className="panel-head">
              <IconCpu style={{ color: "var(--accent)" }} />
              <h2>Model &amp; Budget Allocation</h2>
              <span className={`badge ${hasModel ? "ok" : "warn"}`}>
                {hasModel ? "Configured" : "Default"}
              </span>
            </div>
            <div className="row">
              <label htmlFor="model-input">Model</label>
              <input
                id="model-input"
                type="text"
                placeholder="nex-agi/nex-n2.5-minifree or anthropic/claude-3.5-sonnet"
                value={model}
                onChange={(event) => setModel(event.target.value)}
              />
              <label htmlFor="budget-input">Budget (USD)</label>
              <input
                id="budget-input"
                type="number"
                min="0.01"
                step="0.01"
                className="narrow"
                value={budget}
                onChange={(event) => setBudget(event.target.value)}
              />
              <button
                className="primary"
                onClick={() =>
                  void guard(async () => {
                    setNote(null);
                    await call("set_model", { model });
                    await call("set_budget", { budgetUsd: Number(budget) });
                    await refreshOnboarding();
                    await refreshStatus();
                  }, "profile")
                }
              >
                Save profile
              </button>
            </div>
            <Muted>
              Active inference model identifier and total monetary spending ceiling.
            </Muted>
          </div>

          {/* Card 3: Provider Key & Credentials */}
          <div className="panel">
            <div className="panel-head">
              <IconKey style={{ color: "var(--accent)" }} />
              <h2>Provider Key &amp; Secure Storage</h2>
              <span className={`badge ${hasCredential ? "ok" : "bad"}`}>
                {hasCredential ? "Present" : "Missing"}
              </span>
            </div>
            <div className="row">
              <label htmlFor="secret-input">Provider key</label>
              <input
                id="secret-input"
                type="password"
                placeholder="stored in the OS credential store"
                value={secret}
                onChange={(event) => setSecret(event.target.value)}
              />
              <button
                className="primary"
                onClick={() =>
                  void guard(async () => {
                    const status = await call("save_credential", { secret });
                    setSecret("");
                    setNote(
                      `credential: ${status.present ? "present" : "missing"} (${status.backend})`,
                    );
                    await refreshOnboarding();
                  }, "credential")
                }
              >
                Store credential
              </button>
              <button
                className="danger"
                onClick={() =>
                  void guard(async () => {
                    if (!window.confirm("Remove the stored provider credential? This cannot be undone.")) {
                      return;
                    }
                    const status = await call("delete_credential");
                    setSecret("");
                    setNote(
                      status.present
                        ? `credential is still present after the delete: ${status.note}`
                        : `no credential is stored: ${status.note}`,
                    );
                    await refreshOnboarding();
                  }, "credential")
                }
              >
                Remove
              </button>
              <span className="muted">
                {onboarding
                  ? `credential: ${onboarding.credential.present ? "present" : "missing"} (${onboarding.credential.backend})`
                  : "credential: unknown"}
              </span>
            </div>
            <Muted>
              Keys are sealed directly in the OS native vault (Keychain / Credential Manager) and never logged or reflected in UI.
            </Muted>
          </div>

          {/* Card 4: Recording Profile & Host Actions */}
          <div className="panel">
            <div className="panel-head">
              <IconActivity style={{ color: "var(--accent)" }} />
              <h2>Runtime Profile &amp; Control Actions</h2>
            </div>
            <div className="row">
              <label htmlFor="recording-input">Recording profile</label>
              <select
                id="recording-input"
                value={profile}
                onChange={(event) => setProfile(event.target.value as RecordingProfile)}
              >
                {RECORDING_PROFILES.map((value) => (
                  <option key={value} value={value}>
                    {value}
                  </option>
                ))}
              </select>
              <button
                onClick={() =>
                  void guard(async () => {
                    await call("set_recording_profile", { profile });
                    setNote(`recording profile saved: ${profile}`);
                  }, "recording profile")
                }
              >
                Save
              </button>
            </div>

            <div className="row" style={{ marginTop: 18, paddingTop: 14, borderTop: "1px solid var(--line)" }}>
              <button
                className="primary"
                onClick={() =>
                  void guard(async () => {
                    setNote((await call("start_host")).note);
                    await refreshOnboarding();
                  }, "host")
                }
              >
                Start host
              </button>
              <button
                onClick={() =>
                  void guard(async () => {
                    const force = window.confirm(
                      "Overwrite an existing config/providers.toml? Cancel writes it only when it is missing.",
                    );
                    const path = await call("write_provider_profile", { force });
                    setNote(
                      force
                        ? `provider profile written, replacing the previous file: ${path}`
                        : `provider profile written, or kept as it was when it already existed: ${path}`,
                    );
                  }, "provider profile")
                }
              >
                Write provider profile
              </button>
              {note ? <span className="muted" style={{ color: "var(--accent)" }}>{note}</span> : null}
            </div>
          </div>
        </div>

        {/* Right Column: Telemetry & Dependency Health */}
        <div className="studio-col-side">
          {/* Host Status Card */}
          {onboarding ? (
            <div className="panel" style={{ marginTop: 0 }}>
              <div className="panel-head">
                <span className={`dot ${onboarding.host.reachable ? "ok" : ""}`} />
                <h2>Host</h2>
                <span className={`badge ${onboarding.host.reachable ? "ok" : "bad"}`}>
                  {onboarding.host.reachable ? "ONLINE" : "OFFLINE"}
                </span>
              </div>
              <p className="muted" style={{ fontSize: "13px", fontWeight: 500, marginBottom: 8 }}>
                {onboarding.host.reachable
                  ? `host: pid ${onboarding.host.pid}`
                  : "host: offline"}
                {onboarding.host.emergency_stopped ? " (emergency stopped)" : ""}
              </p>
              {onboarding.host.degraded ? (
                <Muted style={{ color: "var(--bad)" }}>degraded: {onboarding.host.degraded_reason}</Muted>
              ) : null}
              <Muted style={{ fontSize: "12px", opacity: 0.9 }}>{onboarding.note}</Muted>

              <div className="grid2" style={{ marginTop: 14 }}>
                <div className="stat-card">
                  <span className="stat-label">Generation</span>
                  <span className="stat-value mono" style={{ fontSize: "15px" }}>
                    {onboarding.host.generation}
                  </span>
                </div>
                <div className="stat-card">
                  <span className="stat-label">Protocol</span>
                  <span className="stat-value mono" style={{ fontSize: "15px" }}>
                    v{onboarding.host.protocol_version}
                  </span>
                </div>
              </div>
            </div>
          ) : null}

          {/* Dependency Probe Card */}
          <div className="panel">
            <div className="panel-head">
              <IconShield style={{ color: "var(--accent)" }} />
              <h2>Dependency probe</h2>
              <button
                style={{ padding: "4px 10px", fontSize: "12px" }}
                onClick={() =>
                  void guard(async () => {
                    const report = await call("probe_dependencies");
                    setProbe(report);
                    setDepsNote(dependencySummary(report));
                  }, "dependency probe")
                }
              >
                Re-probe
              </button>
            </div>
            {depsNote ? (
              <span className="muted" style={{ display: "block", marginBottom: 10, color: "var(--accent)" }}>
                {depsNote}
              </span>
            ) : null}
            {probe ? (
              <DependencyTable report={probe} />
            ) : (
              <p className="muted">Click "Re-probe" to inspect local toolchains (Git, Rust, Python, etc.).</p>
            )}
          </div>
        </div>
      </div>
    </section>
  );
}
