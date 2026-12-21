import { useEffect, useState } from "react";
import type { HostSettings } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { isFree, setModelEnabled, useCatalogStore } from "../../state/catalogStore";
import { modelRefKey } from "../models/autoModel";
import { activeHost } from "../../state/runtime";
import { useSettingsStore } from "../../state/settingsStore";

const TEMPLATE_LIMIT = 16 * 1024;

export function GitAiSettingsPanel({ settings }: { settings: HostSettings }) {
  const models = useCatalogStore((state) => state.models);
  const save = useSettingsStore((state) => state.save);
  const gitAi = settings.git_ai;
  const [enabled, setEnabled] = useState(gitAi?.enabled !== false);
  const [modelKey, setModelKey] = useState(gitAi?.model_ref ? modelRefKey(gitAi.model_ref) : "");
  const [commitTemplate, setCommitTemplate] = useState(
    gitAi?.commit_message_template ?? "{basePrompt}",
  );
  const [prTemplate, setPrTemplate] = useState(
    gitAi?.pull_request_template ?? "{basePrompt}",
  );
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setEnabled(gitAi?.enabled !== false);
    setModelKey(gitAi?.model_ref ? modelRefKey(gitAi.model_ref) : "");
    setCommitTemplate(gitAi?.commit_message_template ?? "{basePrompt}");
    setPrTemplate(gitAi?.pull_request_template ?? "{basePrompt}");
  }, [gitAi]);

  async function saveSettings() {
    setError(null);
    setMessage(null);
    if (commitTemplate.length > TEMPLATE_LIMIT || prTemplate.length > TEMPLATE_LIMIT) {
      setError(vi.git.settings.templateTooLarge);
      return;
    }
    try {
      const host = activeHost();
      const selected = modelKey
        ? models.find((model) => modelRefKey(model) === modelKey)
        : undefined;
      await save(host, (current) => {
        let next: HostSettings = {
          ...current,
          git_ai: {
            enabled,
            ...(selected
              ? { model_ref: { provider_id: selected.provider_id, model_id: selected.model_id } }
              : {}),
            commit_message_template: commitTemplate,
            pull_request_template: prTemplate,
          },
        };
        if (selected && !isFree(selected)) {
          next = setModelEnabled(next, selected, true);
        }
        return next;
      });
      setMessage(vi.git.settings.saved);
    } catch {
      setError(vi.git.settings.saveFailed);
    }
  }

  return (
    <section className="panel" data-testid="git-ai-settings">
      <h2>{vi.git.settings.title}</h2>
      <div className="settings-fields">
        <label>
          <span>{vi.git.settings.enabled}</span>
          <input
            type="checkbox"
            data-testid="git-ai-enabled"
            checked={enabled}
            onChange={(event) => setEnabled(event.target.checked)}
          />
        </label>
        <label>
          <span>{vi.git.settings.model}</span>
          <select
            data-testid="git-ai-model"
            value={modelKey}
            onChange={(event) => setModelKey(event.target.value)}
          >
            <option value="">{vi.git.settings.modelAuto}</option>
            {models.map((model) => (
              <option key={modelRefKey(model)} value={modelRefKey(model)}>
                {model.display_name} · {model.provider_id}
              </option>
            ))}
          </select>
        </label>
        <label>
          <span>{vi.git.settings.commitTemplate}</span>
          <textarea
            data-testid="git-ai-commit-template"
            rows={4}
            value={commitTemplate}
            onChange={(event) => setCommitTemplate(event.target.value)}
          />
        </label>
        <label>
          <span>{vi.git.settings.prTemplate}</span>
          <textarea
            data-testid="git-ai-pr-template"
            rows={4}
            value={prTemplate}
            onChange={(event) => setPrTemplate(event.target.value)}
          />
        </label>
        <div className="git-ai-variables muted">
          <strong>{vi.git.settings.variables}</strong>
          <p>{vi.git.settings.commitVariables}</p>
          <p>{vi.git.settings.prVariables}</p>
        </div>
        {error ? <p className="error-text">{error}</p> : null}
        {message ? <p className="muted">{message}</p> : null}
        <button
          type="button"
          className="small"
          data-testid="git-ai-save"
          onClick={() => void saveSettings()}
        >
          {vi.git.settings.save}
        </button>
      </div>
    </section>
  );
}
