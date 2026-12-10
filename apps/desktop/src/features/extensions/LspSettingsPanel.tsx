import { AlertTriangle, Check, Download, Loader2, X } from "lucide-react";
import { useState } from "react";
import type { LspLanguage, LspServerState } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { lspKey, useHostStore } from "../../state/hostStore";
import { activeHost } from "../../state/runtime";
import { useSettingsStore } from "../../state/settingsStore";
import { activateOnEnter } from "../planning/RadioGroup";
import { LSP_TARGETS, installLspServer, lspErrorMessage } from "./lspActions";

const LANGUAGES: LspLanguage[] = ["typescript", "python", "rust"];

function LspIcon({ state, installing }: { state: LspServerState; installing: boolean }) {
  if (installing || state === "starting") {
    return <Loader2 size={12} className="tool-spin" aria-hidden="true" />;
  }
  if (state === "ready") return <Check size={12} aria-hidden="true" />;
  if (state === "missing" || state === "failed") {
    return <AlertTriangle size={12} aria-hidden="true" />;
  }
  return <X size={12} aria-hidden="true" />;
}

export function LspSettingsPanel({ workspaceId }: { workspaceId?: string }) {
  const statuses = useHostStore((state) => state.lspStatuses);
  const lspInstalling = useHostStore((state) => state.lspInstalling);
  const setLspInstalling = useHostStore((state) => state.setLspInstalling);
  const applyLspStatus = useHostStore((state) => state.applyLspStatus);
  const settings = useSettingsStore((state) => state.settings);
  const saveSettings = useSettingsStore((state) => state.save);
  const [errors, setErrors] = useState<Partial<Record<LspLanguage, string>>>({});
  const [savingSettings, setSavingSettings] = useState(false);

  const lspEnabled = settings.lsp?.enabled ?? true;
  const attachDiagnostics = settings.lsp?.attach_diagnostics ?? true;

  async function toggleSetting(patch: { enabled?: boolean; attach_diagnostics?: boolean }) {
    if (savingSettings) return;
    setSavingSettings(true);
    try {
      const current = useSettingsStore.getState().settings;
      await saveSettings(activeHost(), {
        ...current,
        lsp: {
          ...current.lsp,
          ...patch,
        },
      });
    } finally {
      setSavingSettings(false);
    }
  }

  async function install(language: LspLanguage) {
    if (lspInstalling[language]) return;
    setLspInstalling(language, true);
    setErrors((prev) => ({ ...prev, [language]: undefined }));
    try {
      const result = await installLspServer(activeHost(), language);
      if (workspaceId) {
        applyLspStatus({
          workspace_id: workspaceId,
          language,
          state: "stopped",
          server_path: result.path,
          version: result.version,
        });
      }
      await useSettingsStore.getState().load(activeHost(), true);
    } catch (caught) {
      setErrors((prev) => ({ ...prev, [language]: lspErrorMessage(caught) }));
    } finally {
      setLspInstalling(language, false);
    }
  }

  return (
    <section className="panel" aria-label={vi.lsp.title} data-testid="lsp-settings-panel">
      <div>
        <h2>{vi.lsp.title}</h2>
        <p className="muted">{vi.lsp.lead}</p>
      </div>

      <div className="ext-stack">
        <label className="ext-checkbox-row">
          <input
            type="checkbox"
            checked={lspEnabled}
            disabled={savingSettings}
            onChange={(event) => void toggleSetting({ enabled: event.currentTarget.checked })}
            onKeyDown={activateOnEnter}
          />
          <span>{vi.lsp.enabledSetting}</span>
        </label>
        <label className="ext-checkbox-row">
          <input
            type="checkbox"
            checked={attachDiagnostics}
            disabled={savingSettings || !lspEnabled}
            onChange={(event) =>
              void toggleSetting({ attach_diagnostics: event.currentTarget.checked })
            }
            onKeyDown={activateOnEnter}
          />
          <span>{vi.lsp.diagnosticsSetting}</span>
        </label>
      </div>

      <ul className="ext-card-list">
        {LANGUAGES.map((language) => {
          const status = workspaceId ? statuses[lspKey(workspaceId, language)] : undefined;
          const installed = settings.lsp?.installed?.find((entry) => entry.language === language);
          const installing = lspInstalling[language] ?? false;
          const info = LSP_TARGETS[language];
          const state: LspServerState = status?.state ?? (installed ? "stopped" : "stopped");
          const errorText = errors[language] ?? status?.error;
          return (
            <li key={language} className="ext-card">
              <div className="ext-card-main">
                <div className="ext-card-head">
                  <strong>{vi.lsp.languages[language]}</strong>
                  <span className="ext-chip">
                    <LspIcon state={state} installing={installing} />
                    <span>
                      {installing ? vi.lsp.states.installing : vi.lsp.states[state]}
                    </span>
                  </span>
                  {installed?.version ?? status?.version ? (
                    <span className="muted">{installed?.version ?? status?.version}</span>
                  ) : null}
                </div>
                {installed?.path ?? status?.server_path ? (
                  <code className="ext-path">{installed?.path ?? status?.server_path}</code>
                ) : info.canDownload && info.version && info.profileSubdir ? (
                  <p className="muted">
                    {vi.lsp.promptTarget(info.serverId, info.version, info.profileSubdir)}
                  </p>
                ) : (
                  <p className="muted">{vi.lsp.promptRustNote}</p>
                )}
                {errorText ? <p className="error-text">{errorText}</p> : null}
              </div>
              {info.canDownload ? (
                <div className="ext-card-actions">
                  <button
                    type="button"
                    className="ghost small"
                    disabled={installing}
                    onClick={() => void install(language)}
                  >
                    <Download size={12} aria-hidden="true" />
                    <span>
                      {installing
                        ? vi.lsp.installing
                        : errorText
                          ? vi.lsp.retryButton
                          : vi.lsp.installButton}
                    </span>
                  </button>
                </div>
              ) : null}
            </li>
          );
        })}
      </ul>
    </section>
  );
}
