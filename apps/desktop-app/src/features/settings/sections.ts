import type { SettingsSectionId } from "../../shared/types/settings";
import type { IconName } from "../../shared/ui";

/**
 * The 11 settings sections (`wind_agent_v1.md` section 36) and their visual
 * grouping. Static on purpose: the rail must render even while the catalog
 * query is loading or the host is offline.
 */
export interface SettingsSectionMeta {
  id: SettingsSectionId;
  label: string;
  icon: IconName;
}

export interface SettingsSectionGroup {
  label: string;
  sections: SettingsSectionMeta[];
}

export const SETTINGS_SECTION_GROUPS: SettingsSectionGroup[] = [
  {
    label: "Application",
    sections: [
      { id: "general", label: "General", icon: "settings" },
      { id: "workspace", label: "Workspace", icon: "folder" },
      { id: "appearance", label: "Appearance", icon: "sliders" },
      { id: "integrations", label: "Integrations", icon: "link" },
    ],
  },
  {
    label: "Runtime",
    sections: [
      { id: "runtime", label: "Runtime", icon: "server" },
      { id: "storage", label: "Storage", icon: "database" },
      { id: "recording", label: "Recording", icon: "camera" },
      { id: "security", label: "Security", icon: "shield" },
    ],
  },
  {
    label: "System",
    sections: [
      { id: "updates", label: "Updates", icon: "download" },
      { id: "diagnostics", label: "Diagnostics", icon: "terminal" },
      { id: "about", label: "About", icon: "info" },
    ],
  },
];

export const SETTINGS_SECTION_IDS: readonly SettingsSectionId[] = SETTINGS_SECTION_GROUPS.flatMap((group) =>
  group.sections.map((section) => section.id),
);

export function isSettingsSectionId(value: string | undefined): value is SettingsSectionId {
  return value != null && (SETTINGS_SECTION_IDS as readonly string[]).includes(value);
}

export function settingsSectionLabel(id: SettingsSectionId): string {
  for (const group of SETTINGS_SECTION_GROUPS) {
    const found = group.sections.find((section) => section.id === id);
    if (found) return found.label;
  }
  return id;
}
