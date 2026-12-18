import { AlertTriangle, Check, Plus, ShieldAlert, Trash2 } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import type { HookDecl, HookOnFailure, HookView } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useSettingsStore } from "../../state/settingsStore";
import { Select } from "../../ui/Select";
import { activateOnEnter } from "../planning/RadioGroup";
import { ModalDialog } from "./ModalDialog";
import {
  HOOK_EVENT_ORDER,
  applyProfileHookEdit,
  approveHook,
  blankProfileHook,
  buildProfileHookDecl,
  groupHooksByEvent,
  hookApprovalStatus,
  listHooks,
  setHookEnabled,
} from "./hooksActions";

function ApprovalChip({ hook }: { hook: HookView }) {
  const status = hookApprovalStatus(hook);
  const label = vi.hooks.approvalStates[status];
  if (status === "approved" || status === "profile") {
    return (
      <span className={`ext-chip${status === "approved" ? " is-ok" : ""}`}>
        <Check size={12} aria-hidden="true" />
        <span>{label}</span>
      </span>
    );
  }
  return (
    <span className={`ext-chip${status === "changed" ? " is-danger" : " is-warn"}`}>
      {status === "changed" ? (
        <AlertTriangle size={12} aria-hidden="true" />
      ) : (
        <ShieldAlert size={12} aria-hidden="true" />
      )}
      <span>{label}</span>
    </span>
  );
}

type ReloadHooksFn = () =>
  Promise<HookView[]>;

export function HookApprovalDialog({
  workspaceId,
  hook,
  onClose,
  onReload,
}: {
  workspaceId: string;
  hook: HookView;
  onClose: () => void;
  onReload: ReloadHooksFn;
}) {
  const approveRef = useRef<HTMLButtonElement>(null);
  const [currentHook, setCurrentHook] = useState(hook);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setCurrentHook(hook);
  }, [hook]);

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      const outcome = await approveHook(
        activeHost(),
        workspaceId,
        currentHook.hook_id,
        currentHook.hash,
      );
      if (outcome.ok) {
        await onReload();
        onClose();
        return;
      }
      if (outcome.kind === "hook_changed") {
        const refreshed = await onReload();
        const updated = refreshed.find((entry) => entry.hook_id === currentHook.hook_id);
        if (updated) {
          setCurrentHook(updated);
        } else {
          setCurrentHook((prev) => ({ ...prev, hash: outcome.currentHash }));
        }
      }
      setError(outcome.message);
    } finally {
      setBusy(false);
    }
  }

  const scripts = currentHook.scripts ?? [];
  const warnings = currentHook.warnings ?? [];

  return (
    <ModalDialog
      title={vi.hooks.dialogTitle}
      busy={busy}
      onClose={onClose}
      initialFocusRef={approveRef}
      testId="hook-approval-dialog"
    >
      <p className="ext-notice-warn" role="note">
        <ShieldAlert size={14} aria-hidden="true" />
        <span>{vi.hooks.securityNotice}</span>
      </p>

      <dl className="settings-grid">
        <dt>{vi.hooks.eventLabel}</dt>
        <dd>{currentHook.event}</dd>
        {currentHook.matcher ? (
          <>
            <dt>{vi.hooks.matcherLabel}</dt>
            <dd><code>{currentHook.matcher}</code></dd>
          </>
        ) : null}
        <dt>{vi.hooks.commandLabel}</dt>
        <dd><code className="ext-path">{currentHook.command}</code></dd>
        <dt>{vi.hooks.currentHashLabel}</dt>
        <dd><code data-testid="hook-current-hash">{currentHook.hash}</code></dd>
        {currentHook.approved_hash ? (
          <>
            <dt>{vi.hooks.approvedHashLabel}</dt>
            <dd><code>{currentHook.approved_hash}</code></dd>
          </>
        ) : null}
      </dl>

      {warnings.length > 0 ? (
        <div className="ext-warnings-box" role="alert" data-testid="hook-dialog-warnings">
          <strong>{vi.hooks.warningsTitle}</strong>
          <ul className="ext-bullet-list">
            {warnings.map((warning, index) => (
              <li key={index}>{warning}</li>
            ))}
          </ul>
        </div>
      ) : null}

      <div className="ext-scroll-box">
        <h4>{vi.hooks.scriptsTitle}</h4>
        {scripts.length === 0 ? (
          <p className="muted">{vi.hooks.noScripts}</p>
        ) : (
          <ul className="ext-file-list">
            {scripts.map((script) => (
              <li key={`${script.path}-${script.sha256}`} className="ext-file-item">
                <div className="ext-file-head">
                  <code>{script.path}</code>
                  <code className="muted">{script.sha256.slice(0, 16)}</code>
                </div>
                <pre className="ext-code-preview">{script.content}</pre>
              </li>
            ))}
          </ul>
        )}
      </div>

      <form onSubmit={(event) => void submit(event)}>
        {error ? <p className="error-text" role="alert">{error}</p> : null}
        <div className="ext-dialog-actions">
          <button type="button" className="ghost" onClick={onClose} disabled={busy}>
            {vi.models.cancel}
          </button>
          <button
            type="submit"
            className="primary"
            ref={approveRef}
            data-testid="hook-approve-submit"
            disabled={busy}
          >
            {busy ? vi.hooks.approving : vi.hooks.approveButton}
          </button>
        </div>
      </form>
    </ModalDialog>
  );
}

export function HooksListSection({
  hooks,
  busyId,
  onToggle,
  onReview,
}: {
  hooks: readonly HookView[];
  busyId: string | null;
  onToggle: (hook: HookView, enabled: boolean) => void;
  onReview: (hook: HookView) => void;
}) {
  if (hooks.length === 0) {
    return <p className="muted">{vi.hooks.empty}</p>;
  }
  const groups = groupHooksByEvent(hooks);
  return (
    <div className="ext-groups">
      {groups.map((group) => (
        <div key={group.event} className="ext-group" data-testid={`hooks-event-${group.event}`}>
          <h3 className="ext-group-title">{group.event}</h3>
          <ul className="ext-card-list">
            {group.hooks.map((hook) => (
              <li key={`${hook.source}-${hook.hook_id}`} className="ext-card" data-testid={`hook-row-${hook.hook_id}`}>
                <div className="ext-card-main">
                  <div className="ext-card-head">
                    <label className="ext-toggle">
                      <input
                        type="checkbox"
                        checked={hook.enabled}
                        disabled={busyId === hook.hook_id}
                        aria-label={vi.hooks.toggleLabel(hook.hook_id, hook.event)}
                        onChange={(event) => onToggle(hook, event.currentTarget.checked)}
                        onKeyDown={activateOnEnter}
                      />
                      <code>{hook.matcher ?? "*"}</code>
                    </label>
                    <span className="ext-chip">{vi.hooks.sources[hook.source]}</span>
                    <ApprovalChip hook={hook} />
                    {hook.on_failure_block ? (
                      <span className="ext-chip is-warn">{vi.hooks.onFailureBlock}</span>
                    ) : null}
                  </div>
                  <code className="ext-path">{hook.command}</code>
                </div>
                {hook.source === "workspace" && !hook.approved ? (
                  <div className="ext-card-actions">
                    <button
                      type="button"
                      className="primary small"
                      aria-label={vi.hooks.reviewButtonLabel(hook.event)}
                      onClick={() => onReview(hook)}
                    >
                      {vi.hooks.reviewButton}
                    </button>
                  </div>
                ) : null}
              </li>
            ))}
          </ul>
        </div>
      ))}
    </div>
  );
}

export function HooksPanel({ workspaceId }: { workspaceId?: string }) {
  const settings = useSettingsStore((state) => state.settings);
  const saveSettings = useSettingsStore((state) => state.save);
  const [hooks, setHooks] = useState<HookView[]>([]);
  const [warnings, setWarnings] = useState<string[]>([]);
  const [loading, setLoading] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reviewing, setReviewing] = useState<HookView | null>(null);

  const [newHook, setNewHook] = useState<HookDecl>(blankProfileHook);
  const [editingProfileHook, setEditingProfileHook] = useState<HookDecl | null>(null);
  const [profileBusy, setProfileBusy] = useState(false);

  const reload = useCallback(async (): Promise<HookView[]> => {
    if (!workspaceId) return [];
    setLoading(true);
    setError(null);
    try {
      const result = await listHooks(activeHost(), workspaceId);
      setHooks(result.hooks);
      setWarnings(result.warnings ?? []);
      return result.hooks;
    } catch {
      setError(vi.hooks.loadFailed);
      return [];
    } finally {
      setLoading(false);
    }
  }, [workspaceId]);

  useEffect(() => {
    void reload();
  }, [reload]);

  async function toggle(hook: HookView, enabled: boolean) {
    setBusyId(hook.hook_id);
    setError(null);
    try {
      await setHookEnabled(
        activeHost(),
        hook.source === "workspace" ? workspaceId : undefined,
        hook.hook_id,
        enabled,
      );
      await reload();
    } catch {
      setError(vi.hooks.toggleFailed);
    } finally {
      setBusyId(null);
    }
  }

  async function saveProfileHooks(update: (hooks: HookDecl[]) => HookDecl[]) {
    setProfileBusy(true);
    setError(null);
    try {
      await saveSettings(activeHost(), (current) => ({
        ...current,
        hooks: {
          ...current.hooks,
          profile_hooks: update(current.hooks?.profile_hooks ?? []),
        },
      }));
      if (useSettingsStore.getState().error) {
        setError(vi.hooks.profileSaveFailed);
        return false;
      }
      await reload();
      return true;
    } catch {
      setError(vi.hooks.profileSaveFailed);
      return false;
    } finally {
      setProfileBusy(false);
    }
  }

  async function addProfileHook(event: FormEvent) {
    event.preventDefault();
    if (profileBusy || newHook.command.trim().length === 0) return;
    const decl = buildProfileHookDecl(newHook);
    const original = editingProfileHook && JSON.stringify(editingProfileHook);
    const saved = await saveProfileHooks((hooks) => {
      const index = original === null ? null : hooks.findIndex((hook) => JSON.stringify(hook) === original);
      if (index === -1) throw new Error(vi.hooks.profileSaveFailed);
      return applyProfileHookEdit(hooks, index, decl);
    });
    if (saved) cancelEditProfileHook();
  }

  function startEditProfileHook(decl: HookDecl) {
    setNewHook({ ...decl });
    setEditingProfileHook(decl);
  }

  function cancelEditProfileHook() {
    setNewHook(blankProfileHook());
    setEditingProfileHook(null);
  }

  if (!workspaceId) {
    return (
      <section className="panel" aria-label={vi.hooks.ariaLabel} data-testid="hooks-panel">
        <h2>{vi.hooks.title}</h2>
        <p className="muted">{vi.skills.noWorkspace}</p>
      </section>
    );
  }

  const profileHooks = settings.hooks?.profile_hooks ?? [];

  return (
    <div className="ext-stack" data-testid="hooks-panel">
      <section className="panel" aria-label={vi.hooks.ariaLabel}>
        <div>
          <h2>{vi.hooks.title}</h2>
          <p className="muted">{vi.hooks.lead}</p>
        </div>

        {error ? <p className="error-text" role="alert">{error}</p> : null}
        {warnings.length > 0 ? (
          <div className="ext-warnings-box" role="alert">
            <strong>{vi.hooks.warningsTitle}</strong>
            <ul className="ext-bullet-list">
              {warnings.map((warning, index) => (
                <li key={index}>{warning}</li>
              ))}
            </ul>
          </div>
        ) : null}
        {loading && hooks.length === 0 ? <p className="muted">{vi.common.loading}</p> : null}

        <HooksListSection
          hooks={hooks}
          busyId={busyId}
          onToggle={(hook, enabled) => void toggle(hook, enabled)}
          onReview={setReviewing}
        />
      </section>

      <section className="panel">
        <h2>{vi.hooks.profileTitle}</h2>
        {profileHooks.length > 0 ? (
          <ul className="ext-card-list">
            {profileHooks.map((decl, index) => (
              <li key={`${decl.event}-${index}`} className="ext-card">
                <div className="ext-card-main">
                  <div className="ext-card-head">
                    <strong>{decl.event}</strong>
                    {decl.matcher ? <code>{decl.matcher}</code> : null}
                    {decl.on_failure === "block" ? (
                      <span className="ext-chip is-warn">{vi.hooks.onFailureBlock}</span>
                    ) : null}
                  </div>
                  <code className="ext-path">{decl.command}</code>
                  {decl.commandWindows ? (
                    <code className="ext-path">{decl.commandWindows}</code>
                  ) : null}
                </div>
                <div className="ext-card-actions">
                  <button
                    type="button"
                    className="ghost small"
                    aria-label={`${vi.hooks.profileEdit} ${decl.event}`}
                    disabled={profileBusy}
                    onClick={() => startEditProfileHook(decl)}
                  >
                    <span>{vi.hooks.profileEdit}</span>
                  </button>
                  <button
                    type="button"
                    className="ghost small danger"
                    aria-label={`${vi.hooks.profileRemove} ${decl.event}`}
                    disabled={profileBusy}
                    onClick={() => {
                      if (JSON.stringify(editingProfileHook) === JSON.stringify(decl)) cancelEditProfileHook();
                      void saveProfileHooks((hooks) => {
                        const target = hooks.findIndex((hook) => JSON.stringify(hook) === JSON.stringify(decl));
                        return hooks.filter((_, itemIndex) => itemIndex !== target);
                      });
                    }}
                  >
                    <Trash2 size={12} aria-hidden="true" />
                    <span>{vi.hooks.profileRemove}</span>
                  </button>
                </div>
              </li>
            ))}
          </ul>
        ) : null}
        <form className="settings-fields" onSubmit={(event) => void addProfileHook(event)}>
          <label>
            <span>{vi.hooks.eventLabel}</span>
            <Select
              value={newHook.event}
              options={HOOK_EVENT_ORDER.map((eventName) => ({
                value: eventName,
                label: eventName,
              }))}
              onChange={(eventName) => setNewHook({ ...newHook, event: eventName })}
            />
          </label>
          <label>
            <span>{vi.hooks.matcherLabel}</span>
            <input
              value={newHook.matcher ?? ""}
              placeholder={vi.hooks.profileMatcherPlaceholder}
              onChange={(event) => setNewHook({ ...newHook, matcher: event.target.value })}
            />
          </label>
          <label>
            <span>{vi.hooks.commandLabel}</span>
            <input
              value={newHook.command}
              placeholder={vi.hooks.profileCommandPlaceholder}
              onChange={(event) => setNewHook({ ...newHook, command: event.target.value })}
            />
          </label>
          <label>
            <span>{vi.hooks.profileCommandWindowsLabel}</span>
            <input
              value={newHook.commandWindows ?? ""}
              placeholder={vi.hooks.profileCommandWindowsPlaceholder}
              onChange={(event) => setNewHook({ ...newHook, commandWindows: event.target.value })}
            />
          </label>
          <label>
            <span>{vi.hooks.profileTimeoutLabel}</span>
            <input
              type="number"
              min={1}
              value={newHook.timeout_secs ?? ""}
              onChange={(event) => {
                const raw = event.target.value;
                setNewHook({
                  ...newHook,
                  timeout_secs: raw.length === 0 ? undefined : Number(raw),
                });
              }}
            />
          </label>
          <label>
            <span>{vi.hooks.profileOnFailureLabel}</span>
            <Select<HookOnFailure>
              value={newHook.on_failure ?? "ignore"}
              options={[
                { value: "ignore", label: vi.hooks.profileOnFailureIgnore },
                { value: "block", label: vi.hooks.profileOnFailureBlock, tone: "warn" },
              ]}
              onChange={(onFailure) => setNewHook({ ...newHook, on_failure: onFailure })}
            />
          </label>
          <div className="ext-dialog-actions ext-full-span">
            {editingProfileHook !== null ? (
              <button
                type="button"
                className="ghost small"
                onClick={cancelEditProfileHook}
                disabled={profileBusy}
              >
                {vi.models.cancel}
              </button>
            ) : null}
            <button
              type="submit"
              className="ghost small"
              disabled={profileBusy || newHook.command.trim().length === 0}
            >
              <Plus size={14} aria-hidden="true" />
              <span>
                {editingProfileHook !== null ? vi.hooks.profileSaveEdit : vi.hooks.profileAdd}
              </span>
            </button>
          </div>
        </form>
      </section>

      {reviewing ? (
        <HookApprovalDialog
          workspaceId={workspaceId}
          hook={reviewing}
          onClose={() => setReviewing(null)}
          onReload={reload}
        />
      ) : null}
    </div>
  );
}
