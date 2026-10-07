import { NavLink, Outlet } from "react-router";
import { cx } from "../../../shared/lib/cx";
import { Icon } from "../../../shared/ui";
import { SETTINGS_SECTION_GROUPS, type SettingsSectionMeta } from "../sections";

/**
 * Full-height settings shell: grouped section rail on the left, the routed
 * section body on the right. The rail is static so OFFLINE still navigates.
 */
export function SettingsLayout() {
  return (
    <div className="flex h-full min-h-0">
      <aside className="flex w-52 shrink-0 flex-col overflow-y-auto border-r border-line bg-surface-1 py-2">
        <div className="px-3 pb-1 pt-2 font-mono text-[10px] font-semibold uppercase tracking-widest text-subtle">
          Settings
        </div>
        {SETTINGS_SECTION_GROUPS.map((group) => (
          <div key={group.label} className="flex flex-col gap-0.5 px-2 pt-2">
            <div className="px-2 pb-0.5 font-mono text-[9.5px] font-semibold uppercase tracking-[0.14em] text-subtle">
              {group.label}
            </div>
            {group.sections.map((section) => (
              <SectionLink key={section.id} section={section} />
            ))}
          </div>
        ))}
      </aside>
      <div className="min-h-0 min-w-0 flex-1">
        <Outlet />
      </div>
    </div>
  );
}

function SectionLink({ section }: { section: SettingsSectionMeta }) {
  return (
    <NavLink
      to={`/settings/${section.id}`}
      className={({ isActive }) =>
        cx(
          "flex h-8 items-center gap-2.5 rounded-md px-2 text-[13px] font-medium transition-colors",
          isActive ? "bg-accent-soft text-heading" : "text-muted hover:bg-surface-2 hover:text-text",
        )
      }
    >
      {({ isActive }) => (
        <>
          <span className={cx("shrink-0", isActive ? "text-accent" : "text-subtle")}>
            <Icon name={section.icon} size={14} />
          </span>
          <span className="truncate">{section.label}</span>
        </>
      )}
    </NavLink>
  );
}
