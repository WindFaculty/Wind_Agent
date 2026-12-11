import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import type { BackgroundSettings, TraySettings } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { HostClient } from "../../ipc/host";
import { DEFAULT_HOST_SETTINGS, useSettingsStore } from "../../state/settingsStore";
import { activateOnEnter } from "../planning/RadioGroup";
import { capKeys, rpcError, validInteger, type Cap } from "./managerActions";
import { LoadState, noParams, useManagerQuery } from "./managerQuery";

const strings = vi.manager.background;
const trayKeys = ["close_to_tray", "autostart", "notify_needs_approval", "notify_failed", "notify_done"] as const;
const limitKeys = ["max_parallel_runs", ...capKeys] as const;
type Limit = Cap | "max_parallel_runs";
type BackgroundLimits = Pick<BackgroundSettings, Limit>;
type LimitsDraft = Partial<Record<Limit, string>>;
type LimitsErrors = Partial<Record<Limit, string>>;
type SettingsWriteResult = Promise<unknown>;
const limitLabels = { max_parallel_runs: strings.max_parallel_runs, ...vi.manager.capLabels };

export function prepareBackgroundLimits(draft: LimitsDraft) {
  const values: BackgroundLimits = {};
  const errors: LimitsErrors = {};
  for (const key of limitKeys) {
    const value = draft[key];
    if (value === undefined) continue;
    if (!validInteger(value, 1, key === "max_parallel_runs" ? 6 : Number.MAX_SAFE_INTEGER)) {
      errors[key] = key === "max_parallel_runs" ? strings.invalidParallel : vi.manager.invalidCap;
    } else {
      values[key] = Number(value);
    }
  }
  return { values, errors };
}

export function saveBackgroundSettings(host: HostClient, caps: BackgroundLimits, tray: TraySettings) {
  return useSettingsStore.getState().updateFresh(host, (current) => ({
    ...current,
    background: { ...current.background, ...caps },
    tray: { ...current.tray, ...tray },
  }));
}

export function BackgroundFields({ enabled, onEnabled, background, tray, checkedTray, onTray,
  caps, onCaps, errors, busy }: {
  enabled: boolean; onEnabled: (enabled: boolean) => void;
  background?: BackgroundSettings; tray?: TraySettings;
  checkedTray: TraySettings; onTray: (patch: TraySettings) => void;
  caps: LimitsDraft; onCaps: (caps: LimitsDraft) => void; errors: LimitsErrors; busy: boolean;
}) {
  const prefix = useId();
  return (
    <fieldset disabled={busy} className="manager-editor">
      <label>
        <input type="checkbox" checked={enabled} aria-describedby={`${prefix}-enabled`} onKeyDown={activateOnEnter}
          onChange={(event) => onEnabled(event.currentTarget.checked)} /> {strings.enabled}
      </label>
      <p id={`${prefix}-enabled`} className="muted">{strings.enabledHint}</p>
      {trayKeys.map((key) => {
        const hint = key === "close_to_tray" ? strings.closeHint : key === "autostart" ? strings.autostartHint : undefined;
        const id = `${prefix}-${key}`;
        return (
          <div key={key}>
            <label>
              <input type="checkbox" checked={checkedTray[key] ?? tray?.[key] ?? DEFAULT_HOST_SETTINGS.tray?.[key] ?? false}
                aria-describedby={hint ? id : undefined} onKeyDown={activateOnEnter}
                onChange={(event) => onTray({ ...checkedTray, [key]: event.currentTarget.checked })} /> {strings[key]}
            </label>
            {hint ? <p id={id} className="muted">{hint}</p> : null}
          </div>
        );
      })}
      <div className="manager-settings-limits">
        {limitKeys.map((key) => {
          const id = `${prefix}-${key}`;
          return (
            <div key={key} className="manager-field">
              <label htmlFor={id}>{limitLabels[key]}</label>
              <input id={id} type="number" min={1} max={key === "max_parallel_runs" ? 6 : undefined}
                value={caps[key] ?? background?.[key] ?? DEFAULT_HOST_SETTINGS.background?.[key] ?? ""}
                aria-invalid={!!errors[key]} aria-describedby={errors[key] ? `${id}-error` : undefined}
                onChange={(event) => onCaps({ ...caps, [key]: event.currentTarget.value })} />
              {errors[key] ? <p id={`${id}-error`} className="error-text" role="alert">{errors[key]}</p> : null}
            </div>
          );
        })}
      </div>
    </fieldset>
  );
}

export function BackgroundSettingsPanel({ host }: { host: HostClient }) {
  const settings = useSettingsStore((state) => state.settings);
  const saving = useSettingsStore((state) => state.saving);
  const budget = useManagerQuery(host, "budgets/status", noParams);
  const backgroundBudgets = budget.data?.budgets.filter((entry) => entry.scope === "background");
  const [tray, setTray] = useState<TraySettings>({});
  const [caps, setCaps] = useState<LimitsDraft>({});
  const [errors, setErrors] = useState<LimitsErrors>({});
  const [error, setError] = useState<string>();
  const [saved, setSaved] = useState(false);
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const changed = Object.keys(caps).length > 0 || Object.keys(tray).length > 0;

  useEffect(() => {
    const refresh = () => {
      if (!pending.current && !useSettingsStore.getState().saving) void useSettingsStore.getState().load(host, true);
    };
    refresh();
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [host]);

  async function write(
    action: () => SettingsWriteResult,
    onSuccess: () => void,
  ) {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    setError(undefined);
    setSaved(false);
    try {
      await action();
      setSaved(true);
      onSuccess();
    } catch (cause) {
      setError(rpcError(cause)?.code === "invalid_params" ? strings.invalidSettings : vi.settings.saveFailed);
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!changed) return;
    const { values, errors } = prepareBackgroundLimits(caps);
    setErrors(errors);
    if (Object.keys(errors).length > 0) return;
    void write(() => saveBackgroundSettings(host, values, tray), () => {
      setCaps({});
      setTray({});
    });
  }

  return (
    <>
      <section className="panel" aria-label={strings.title}>
        <h2>{strings.title}</h2>
        <form noValidate onSubmit={submit}>
          <BackgroundFields enabled={settings.background?.enabled ?? true}
            onEnabled={(enabled) => void write(() => useSettingsStore.getState().setBackgroundEnabled(host, enabled), () => {})}
            tray={settings.tray} background={settings.background} checkedTray={tray} caps={caps} errors={errors} busy={busy || saving}
            onTray={(patch) => { setTray(patch); setSaved(false); }}
            onCaps={(draft) => { setCaps(draft); setSaved(false); setErrors({}); }} />
          {error ? <p role="alert" className="error-text">{error}</p> : null}
          {saved ? <p role="status">{vi.settings.saved}</p> : null}
          <button type="submit" className="primary" disabled={busy || saving || !changed}>{vi.editor.save}</button>
        </form>
      </section>
      <section className="panel" aria-label={strings.budget}>
        <h2>{strings.budget}</h2>
        <p className="muted">{strings.budgetHint}</p>
        {!backgroundBudgets ? <LoadState label={strings.budget} error={budget.error} reload={budget.reload} /> :
          backgroundBudgets.length ? (
            <ul className="manager-list">
              {backgroundBudgets.map((entry) => (
                <li key={entry.id}>
                  <strong>{entry.id}</strong>
                  <p>{strings.periods[entry.period]} · {strings.spent(entry.spent_usd, entry.limit_usd)}</p>
                </li>
              ))}
            </ul>
          ) : <p>{vi.manager.noBudget}</p>}
      </section>
    </>
  );
}
