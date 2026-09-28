/**
 * The shell: header, the five tabs, and the panel registry.
 *
 * `PANELS` is a `Record<TabName, ...>` over the `TABS` union, so a tab without
 * a panel is a compile error. That is the same guarantee `ui_contract.rs:169-180`
 * used to get by parsing the old markup for a matching `id="tab-<name>"`, and
 * it is strictly stronger: the tab and its panel are one value, so there is no
 * second file for them to drift apart in.
 */
import { useCallback, useEffect, useState, type ReactElement } from "react";
import { DesktopProvider, useDesktop } from "./lib/desktop";
import { badgeClass } from "./lib/format";
import { SetupPanel } from "./panels/SetupPanel";
import { MissionPanel } from "./panels/MissionPanel";
import { TasksPanel } from "./panels/TasksPanel";
import { RunPanel } from "./panels/RunPanel";
import { SettingsPanel } from "./panels/SettingsPanel";
import { AgentPanel } from "./panels/AgentPanel";
import { RouterPanel } from "./panels/RouterPanel";
import { RecordingPanel } from "./panels/RecordingPanel";
import {
  IconSetup,
  IconMission,
  IconTasks,
  IconRun,
  IconSettings,
  IconCpu,
  IconRouter,
  IconActivity,
} from "./components/icons";

/** `ui/index.html:29-33`, in order, with `agent`, `router` and `recording` appended. */
const TABS = [
  "setup",
  "mission",
  "tasks",
  "run",
  "agent",
  "router",
  "recording",
  "settings",
] as const;
type TabName = (typeof TABS)[number];

const TAB_LABELS: Record<TabName, string> = {
  setup: "Setup",
  mission: "Mission",
  tasks: "Tasks",
  run: "Run",
  agent: "Agent",
  router: "Router",
  recording: "Recording",
  settings: "Settings",
};

const TAB_ICONS: Record<TabName, ReactElement> = {
  setup: <IconSetup />,
  mission: <IconMission />,
  tasks: <IconTasks />,
  run: <IconRun />,
  agent: <IconCpu />,
  router: <IconRouter />,
  recording: <IconActivity />,
  settings: <IconSettings />,
};

/** What every registered panel is rendered with. Only Tasks needs it. */
type PanelProps = { onOpenRun: (taskId: string) => void };

/**
 * The panel registry.
 * Lives at module scope to avoid unmounting components on shell re-render.
 */
const PANELS: Record<TabName, (props: PanelProps) => ReactElement> = {
  setup: () => <SetupPanel />,
  mission: () => <MissionPanel />,
  tasks: (props) => <TasksPanel {...props} />,
  run: () => <RunPanel />,
  agent: () => <AgentPanel />,
  router: () => <RouterPanel />,
  recording: () => <RecordingPanel />,
  settings: () => <SettingsPanel />,
};

function Shell() {
  const { status, onboarding, error, openRun, refreshStatus, refreshOnboarding, refreshTasks } =
    useDesktop();
  const [tab, setTab] = useState<TabName>("setup");

  /** `ui/commands.js:96-108`: opening a run switches to the Run tab. */
  const handleOpenRun = useCallback(
    (taskId: string) => {
      void openRun(taskId);
      setTab("run");
    },
    [openRun],
  );

  // Initial data loading
  useEffect(() => {
    void (async () => {
      await refreshStatus();
      await refreshOnboarding();
      await refreshTasks();
    })();
  }, [refreshOnboarding, refreshStatus, refreshTasks]);

  const onTabClick = (name: TabName) => {
    setTab(name);
  };

  // Resolved per render; the type behind it is stable.
  const Panel = PANELS[tab];

  return (
    <div className="app">
      <header>
        <div className="brand">
          <span className="logo" title="WindAgent Runtime">W</span>
          <div>
            <h1>WindAgent</h1>
            <p className="muted" id="header-sub">
              {status ? `${status.pipe} · ${status.data_dir}` : "desktop coding alpha"}
            </p>
          </div>
        </div>
        <div className="header-status">
          <span className="badge" id="channel-badge">
            {status?.channel ?? "STABLE"}
          </span>
          <span className={`badge ${badgeClass(onboarding?.state ?? "EMPTY")}`} id="onboarding-badge">
            {onboarding?.state ?? "EMPTY"}
          </span>
          <span className={`dot ${onboarding?.host.reachable ? "ok" : ""}`} id="host-dot" />
          <span className="muted" id="host-line">
            {onboarding
              ? onboarding.host.reachable
                ? `host: pid ${onboarding.host.pid}`
                : "host: offline"
              : "host: unknown"}
          </span>
          <span className="muted mono" id="digest-line">
            {status ? `${status.version} ${String(status.build_digest).slice(0, 19)}` : ""}
          </span>
        </div>
      </header>

      <div className="shell">
        <nav>
          <div className="nav-section-title">Navigation</div>
          {TABS.map((name) => (
            <button
              key={name}
              type="button"
              className={name === tab ? "tab active" : "tab"}
              data-tab={name}
              aria-current={name === tab}
              aria-controls={`tab-${name}`}
              onClick={() => onTabClick(name)}
            >
              <span className="tab-icon" aria-hidden="true">
                {TAB_ICONS[name]}
              </span>
              <span>{TAB_LABELS[name]}</span>
            </button>
          ))}
          <div className="nav-spacer" />
          <div className="nav-footer-card">
            <div className="mono" style={{ color: "var(--text-heading)", fontWeight: 600, marginBottom: 4 }}>
              Engine Mode
            </div>
            <div className="mono" style={{ fontSize: "11px", color: "var(--muted)" }}>
              {onboarding?.host.reachable ? (
                <span style={{ color: "var(--ok)" }}>● Host Active</span>
              ) : (
                <span style={{ color: "var(--bad)" }}>○ Host Offline</span>
              )}
            </div>
            <div className="mono" style={{ fontSize: "10px", marginTop: 4, opacity: 0.7 }}>
              {status?.version ? `v${status.version}` : "v0.1.0"} · local IPC
            </div>
          </div>
        </nav>

        <main>
          {error ? (
            <p className="verification failed" role="alert">
              {error}
            </p>
          ) : null}
          <Panel onOpenRun={handleOpenRun} />
        </main>
      </div>
    </div>
  );
}

export function App() {
  return (
    <DesktopProvider>
      <Shell />
    </DesktopProvider>
  );
}
