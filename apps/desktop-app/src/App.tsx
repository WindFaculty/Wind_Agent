import { useEffect, useState } from "react";
import { call } from "./lib/invoke";
import type { AppStatus } from "./bindings";

/**
 * The five tabs of the desktop UI, in the order `ui/index.html:29-33` declares
 * them. Modelled as a union so a tab without a panel below is a compile error --
 * this is what `ui_contract.rs:169-180` used to check by parsing the old
 * markup, and a union plus a `Record` is a stronger form of the same check.
 */
const TABS = ["setup", "mission", "tasks", "run", "settings"] as const;
type TabName = (typeof TABS)[number];

const TAB_LABELS: Record<TabName, string> = {
  setup: "Setup",
  mission: "Mission",
  tasks: "Tasks",
  run: "Run",
  settings: "Settings",
};

/**
 * Placeholder for the four tabs still served by the old vanilla renderer.
 * `settings` is the first page migrated in this PR.
 */
function NotYetMigrated({ tab }: { tab: TabName }) {
  return (
    <section className="panel" data-panel={tab}>
      <h2>{TAB_LABELS[tab]}</h2>
      <p>
        Trang này chưa được chuyển sang React. Bản vanilla vẫn nằm ở
        <code> ui/</code> cho tới khi lượt migrate tương ứng chạy.
      </p>
    </section>
  );
}

function SettingsPanel() {
  return (
    <section className="panel" data-panel="settings">
      <h2>Settings</h2>
      <p>Đang được migrate trong PR này.</p>
    </section>
  );
}

/** Exhaustiveness: a new `TabName` with no entry here fails to compile. */
const PANELS: Record<TabName, () => React.JSX.Element> = {
  setup: () => <NotYetMigrated tab="setup" />,
  mission: () => <NotYetMigrated tab="mission" />,
  tasks: () => <NotYetMigrated tab="tasks" />,
  run: () => <NotYetMigrated tab="run" />,
  settings: SettingsPanel,
};

function useAppStatus(): { status: AppStatus | null; error: string | null } {
  const [status, setStatus] = useState<AppStatus | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    call("app_status").then(
      (value) => {
        if (live) setStatus(value);
      },
      (cause: unknown) => {
        if (live) setError(cause instanceof Error ? cause.message : String(cause));
      },
    );
    return () => {
      live = false;
    };
  }, []);

  return { status, error };
}

export function App() {
  const [tab, setTab] = useState<TabName>("setup");
  const { status, error } = useAppStatus();
  const Panel = PANELS[tab];

  return (
    <div className="app">
      <header className="app-header">
        <h1>WindAgent</h1>
        {error ? (
          <span className="app-status app-status--bad">{error}</span>
        ) : status ? (
          <span className="app-status">
            {status.version} &middot; {status.channel} &middot; {status.badge}
          </span>
        ) : (
          <span className="app-status">connecting&hellip;</span>
        )}
      </header>

      <nav className="tabs">
        {TABS.map((name) => (
          <button
            key={name}
            type="button"
            className={name === tab ? "tab active" : "tab"}
            data-tab={name}
            aria-current={name === tab}
            onClick={() => setTab(name)}
          >
            {TAB_LABELS[name]}
          </button>
        ))}
      </nav>

      <main>
        <Panel />
      </main>
    </div>
  );
}
