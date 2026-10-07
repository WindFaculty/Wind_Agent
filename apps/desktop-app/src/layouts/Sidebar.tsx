import { NavLink } from "react-router";
import { cx } from "../shared/lib/cx";
import { Icon, type IconName } from "../shared/ui";
import { setSidebarCollapsed, useUiState } from "../shared/state/uiStore";

interface NavItem {
  to: string;
  label: string;
  icon: IconName;
  end?: boolean;
}

const PRODUCT_NAV: NavItem[] = [
  { to: "/overview", label: "Overview", icon: "overview" },
  { to: "/agent", label: "Agent", icon: "agent" },
  { to: "/assets", label: "Assets", icon: "assets" },
  { to: "/film", label: "Film Studio", icon: "film" },
  { to: "/projects", label: "Projects", icon: "projects" },
];

const SYSTEM_NAV: NavItem[] = [
  { to: "/router", label: "Router", icon: "router" },
  { to: "/local-decision", label: "Local Decision", icon: "decision" },
  { to: "/settings", label: "Settings", icon: "settings" },
];

/** `wind_agent_v1.md` section 9 — the stable V1 navigation. */
export function Sidebar() {
  const { sidebarCollapsed } = useUiState();

  return (
    <nav
      aria-label="Primary"
      className={cx(
        "flex shrink-0 flex-col border-r border-line bg-surface-1 transition-[width]",
        sidebarCollapsed ? "w-14" : "w-56",
      )}
      data-testid="sidebar"
    >
      <div className={cx("flex flex-col gap-0.5 p-2", sidebarCollapsed && "items-center")}>
        {!sidebarCollapsed ? <SidebarSection label="Workspace" /> : null}
        {PRODUCT_NAV.map((item) => (
          <SidebarLink key={item.to} item={item} collapsed={sidebarCollapsed} />
        ))}
        {!sidebarCollapsed ? <SidebarSection label="System" /> : <div className="my-1 h-px w-8 bg-line" />}
        {SYSTEM_NAV.map((item) => (
          <SidebarLink key={item.to} item={item} collapsed={sidebarCollapsed} />
        ))}
      </div>
      <div className="flex-1" />
      <div className="flex items-center justify-between border-t border-line p-2">
        {!sidebarCollapsed ? (
          <span className="font-mono text-[10px] uppercase tracking-widest text-subtle">Desktop V1</span>
        ) : null}
        <button
          type="button"
          onClick={() => setSidebarCollapsed(!sidebarCollapsed)}
          aria-label={sidebarCollapsed ? "Expand sidebar" : "Collapse sidebar"}
          title={sidebarCollapsed ? "Expand sidebar" : "Collapse sidebar"}
          className="flex h-7 w-7 items-center justify-center rounded-md text-muted hover:bg-surface-2 hover:text-text"
        >
          <Icon name={sidebarCollapsed ? "panel-right" : "panel-left"} size={14} />
        </button>
      </div>
    </nav>
  );
}

function SidebarSection({ label }: { label: string }) {
  return (
    <div className="px-2 pb-1 pt-3 font-mono text-[9.5px] font-semibold uppercase tracking-[0.14em] text-subtle">
      {label}
    </div>
  );
}

function SidebarLink({ item, collapsed }: { item: NavItem; collapsed: boolean }) {
  return (
    <NavLink
      to={item.to}
      end={item.end}
      title={collapsed ? item.label : undefined}
      className={({ isActive }) =>
        cx(
          "flex h-8 items-center gap-2.5 rounded-md px-2 text-[13px] font-medium transition-colors",
          collapsed && "justify-center px-0",
          isActive ? "bg-accent-soft text-heading" : "text-muted hover:bg-surface-2 hover:text-text",
        )
      }
    >
      {({ isActive }) => (
        <>
          <span className={cx("shrink-0", isActive ? "text-accent" : "text-subtle")}>
            <Icon name={item.icon} size={15} />
          </span>
          {!collapsed ? <span className="truncate">{item.label}</span> : null}
          {isActive && !collapsed ? <span className="ml-auto h-1.5 w-1.5 rounded-full bg-accent" /> : null}
        </>
      )}
    </NavLink>
  );
}
