import { AlertTriangle, Check, EyeOff, FileCode, Pencil, Plus, Trash2, X } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import type { SkillInstallPreview, SkillSource, SkillSummary } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useHostStore } from "../../state/hostStore";
import { activateOnEnter } from "../planning/RadioGroup";
import { ModalDialog } from "./ModalDialog";
import {
  SKILL_SOURCE_ORDER,
  canConfirmSkillInstall,
  canSubmitSkill,
  confirmSkillInstall,
  listSkills,
  parseInvalidSkillReason,
  previewSkillInstall,
  removeUserSkill,
  setSkillEnabled,
  skillsErrorMessage,
  upsertUserSkill,
  winningSkillSource,
} from "./skillsActions";

export function SkillPreviewDialog({
  preview,
  onClose,
  onConfirmed,
}: {
  preview: SkillInstallPreview;
  onClose: () => void;
  onConfirmed: () => void;
}) {
  const confirmRef = useRef<HTMLButtonElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const pending = useRef(false);
  const [replace, setReplace] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const canConfirm = canConfirmSkillInstall(preview);

  async function confirm(event: FormEvent) {
    event.preventDefault();
    if (!canConfirm || busy || pending.current) return;
    setBusy(true);
    setError(null);
    try {
      const ran = await confirmSkillInstall(
        activeHost(),
        {
          staging_id: preview.staging_id,
          replace,
        },
        pending,
      );
      if (!ran) return;
      onConfirmed();
      onClose();
    } catch (caught) {
      setError(skillsErrorMessage(caught, vi.skills.confirmInstallFailed));
    } finally {
      setBusy(false);
    }
  }

  return (
    <ModalDialog
      title={vi.skills.previewTitle(preview.name)}
      busy={busy}
      onClose={onClose}
      initialFocusRef={canConfirm ? confirmRef : closeRef}
      testId="skill-preview-dialog"
    >
      <p className="muted">{preview.description}</p>
      {!canConfirm ? (
        <p className="error-text" role="alert">
          {vi.skills.missingContentNotice}
        </p>
      ) : null}
      <div className="ext-scroll-box">
        <h4>{vi.skills.previewFiles}</h4>
        <ul className="ext-file-list">
          {preview.files.map((file) => (
            <li key={file.path} className="ext-file-item">
              <div className="ext-file-head">
                <FileCode size={13} aria-hidden="true" />
                <code>{file.path}</code>
                <span className="muted">{`${file.size} B`}</span>
                {file.binary ? <span className="ext-chip">{vi.skills.binaryFile}</span> : null}
                {file.script ? <span className="ext-chip is-warn">{vi.skills.scriptFile}</span> : null}
              </div>
              {!file.binary && file.content !== undefined ? (
                <pre className="ext-code-preview">{file.content}</pre>
              ) : null}
            </li>
          ))}
        </ul>
      </div>
      <form onSubmit={(event) => void confirm(event)}>
        {preview.existing ? (
          <label className="ext-checkbox-row">
            <input
              type="checkbox"
              checked={replace}
              disabled={busy}
              onChange={(event) => setReplace(event.currentTarget.checked)}
              onKeyDown={activateOnEnter}
            />
            <span>{vi.skills.replaceExisting}</span>
          </label>
        ) : null}
        {error ? <p className="error-text" role="alert">{error}</p> : null}
        <div className="ext-dialog-actions">
          <button type="button" className="ghost" ref={closeRef} onClick={onClose} disabled={busy}>
            {vi.common.close}
          </button>
          <button
            type="submit"
            className="primary"
            ref={confirmRef}
            data-testid="skill-confirm-install"
            disabled={!canConfirm || busy}
          >
            {busy ? vi.skills.installing : vi.skills.confirmInstall}
          </button>
        </div>
      </form>
    </ModalDialog>
  );
}

export function SkillRemoveDialog({
  skill,
  onClose,
  onRemoved,
}: {
  skill: SkillSummary;
  onClose: () => void;
  onRemoved: () => void;
}) {
  const confirmRef = useRef<HTMLButtonElement>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function confirm() {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await removeUserSkill(activeHost(), skill.name);
      onRemoved();
      onClose();
    } catch (caught) {
      setError(skillsErrorMessage(caught, vi.skills.removeFailed));
    } finally {
      setBusy(false);
    }
  }

  return (
    <ModalDialog
      title={vi.skills.removeTitle}
      busy={busy}
      onClose={onClose}
      initialFocusRef={confirmRef}
      testId="skill-remove-dialog"
    >
      <p>{vi.skills.removeBody(skill.name, skill.path)}</p>
      {error ? <p className="error-text" role="alert">{error}</p> : null}
      <div className="ext-dialog-actions">
        <button type="button" className="ghost" onClick={onClose} disabled={busy}>
          {vi.models.cancel}
        </button>
        <button
          type="button"
          className="danger"
          ref={confirmRef}
          onClick={() => void confirm()}
          disabled={busy}
        >
          {vi.skills.confirmRemove}
        </button>
      </div>
    </ModalDialog>
  );
}

export function SkillsListSection({
  skills,
  busyKey,
  onToggle,
  onEdit,
  onRemove,
}: {
  skills: readonly SkillSummary[];
  busyKey: string | null;
  onToggle: (skill: SkillSummary, enabled: boolean) => void;
  onEdit: (skill: SkillSummary) => void;
  onRemove: (skill: SkillSummary) => void;
}) {
  if (skills.length === 0) {
    return <p className="muted">{vi.skills.empty}</p>;
  }
  const bySource = new Map<SkillSource, SkillSummary[]>();
  for (const source of SKILL_SOURCE_ORDER) bySource.set(source, []);
  for (const skill of skills) {
    const list = bySource.get(skill.source) ?? [];
    list.push(skill);
    bySource.set(skill.source, list);
  }

  return (
    <div className="ext-groups">
      {SKILL_SOURCE_ORDER.map((source) => {
        const group = bySource.get(source) ?? [];
        if (group.length === 0) return null;
        const sourceLabel = vi.skills.sources[source];
        return (
          <div key={source} className="ext-group" data-testid={`skills-source-${source}`}>
            <h3 className="ext-group-title">{sourceLabel}</h3>
            <ul className="ext-card-list">
              {group.map((skill) => {
                const invalidReason = parseInvalidSkillReason(skill.description);
                const winner = winningSkillSource(skill, skills);
                const key = `${skill.source}:${skill.path}`;
                const toggleDisabled =
                  busyKey === key || invalidReason !== null || skill.shadowed;
                return (
                  <li
                    key={key}
                    className="ext-card"
                    data-testid={`skill-card-${skill.path.replaceAll(/[^a-zA-Z0-9]+/g, "-")}`}
                  >
                    <div className="ext-card-main">
                      <div className="ext-card-head">
                        <label className="ext-toggle">
                          <input
                            type="checkbox"
                            checked={skill.enabled}
                            disabled={toggleDisabled}
                            aria-label={vi.skills.toggleLabel(skill.name, sourceLabel)}
                            onChange={(event) => onToggle(skill, event.currentTarget.checked)}
                            onKeyDown={activateOnEnter}
                          />
                          <strong>{skill.name}</strong>
                        </label>
                        <span className="ext-chip">{sourceLabel}</span>
                        {invalidReason !== null ? (
                          <span className="ext-chip is-danger">
                            <AlertTriangle size={12} aria-hidden="true" />
                            <span>{vi.skills.invalidBadge}</span>
                          </span>
                        ) : skill.shadowed ? (
                          <span className="ext-chip is-warn">
                            <EyeOff size={12} aria-hidden="true" />
                            <span>
                              {vi.skills.shadowedBy(
                                winner ? vi.skills.sources[winner] : vi.skills.shadowedFallback,
                              )}
                            </span>
                          </span>
                        ) : (
                          <span className={`ext-chip${skill.enabled ? " is-ok" : ""}`}>
                            {skill.enabled ? (
                              <Check size={12} aria-hidden="true" />
                            ) : (
                              <X size={12} aria-hidden="true" />
                            )}
                            <span>{skill.enabled ? vi.skills.enabled : vi.skills.disabled}</span>
                          </span>
                        )}
                      </div>
                      <p className={invalidReason !== null ? "error-text" : "muted"}>
                        {invalidReason !== null
                          ? vi.skills.invalidReason(invalidReason)
                          : skill.description}
                      </p>
                      <code className="ext-path">{skill.path}</code>
                    </div>
                    {skill.source === "profile" ? (
                      <div className="ext-card-actions">
                        {invalidReason === null ? (
                          <button
                            type="button"
                            className="ghost small"
                            aria-label={vi.skills.editButtonLabel(skill.name)}
                            onClick={() => onEdit(skill)}
                          >
                            <Pencil size={12} aria-hidden="true" />
                            <span>{vi.skills.editButton}</span>
                          </button>
                        ) : null}
                        <button
                          type="button"
                          className="ghost small danger"
                          aria-label={vi.skills.removeButtonLabel(skill.name)}
                          onClick={() => onRemove(skill)}
                        >
                          <Trash2 size={12} aria-hidden="true" />
                          <span>{vi.skills.removeButton}</span>
                        </button>
                      </div>
                    ) : null}
                  </li>
                );
              })}
            </ul>
          </div>
        );
      })}
    </div>
  );
}

export function SkillsPanel({ workspaceId }: { workspaceId?: string }) {
  const revision = useHostStore((state) =>
    workspaceId ? (state.skillsRevisionByWorkspace[workspaceId] ?? 0) : 0,
  );
  const [skills, setSkills] = useState<SkillSummary[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busyKey, setBusyKey] = useState<string | null>(null);

  const [sourceUrl, setSourceUrl] = useState("");
  const [previewBusy, setPreviewBusy] = useState(false);
  const [preview, setPreview] = useState<SkillInstallPreview | null>(null);
  const [removing, setRemoving] = useState<SkillSummary | null>(null);

  const [formOpen, setFormOpen] = useState(false);
  const [editing, setEditing] = useState(false);
  const [draftName, setDraftName] = useState("");
  const [draftDescription, setDraftDescription] = useState("");
  const [draftBody, setDraftBody] = useState("");
  const [saveBusy, setSaveBusy] = useState(false);

  const reload = useCallback(async () => {
    if (!workspaceId) return;
    setLoading(true);
    setError(null);
    try {
      const result = await listSkills(activeHost(), workspaceId);
      setSkills(result);
    } catch {
      setError(vi.skills.loadFailed);
    } finally {
      setLoading(false);
    }
  }, [workspaceId]);

  useEffect(() => {
    void reload();
  }, [reload, revision]);

  async function toggle(skill: SkillSummary, enabled: boolean) {
    if (!workspaceId) return;
    const key = `${skill.source}:${skill.path}`;
    setBusyKey(key);
    setError(null);
    setNotice(null);
    try {
      await setSkillEnabled(activeHost(), {
        name: skill.name,
        source: skill.source,
        workspace_id: workspaceId,
        enabled,
      });
      await reload();
    } catch (caught) {
      setError(skillsErrorMessage(caught, vi.skills.loadFailed));
    } finally {
      setBusyKey(null);
    }
  }

  async function startPreview(event: FormEvent) {
    event.preventDefault();
    if (previewBusy || sourceUrl.trim().length === 0) return;
    setPreviewBusy(true);
    setError(null);
    setNotice(null);
    try {
      const next = await previewSkillInstall(activeHost(), sourceUrl);
      setPreview(next);
    } catch (caught) {
      setError(skillsErrorMessage(caught, vi.skills.installFailed));
    } finally {
      setPreviewBusy(false);
    }
  }

  async function submitSkillForm(event: FormEvent) {
    event.preventDefault();
    if (saveBusy || !canSubmitSkill(editing, draftBody)) return;
    setSaveBusy(true);
    setError(null);
    setNotice(null);
    try {
      await upsertUserSkill(activeHost(), {
        name: draftName.trim(),
        description: draftDescription.trim(),
        body: draftBody,
      });
      setFormOpen(false);
      setEditing(false);
      setDraftName("");
      setDraftDescription("");
      setDraftBody("");
      await reload();
    } catch (caught) {
      setError(skillsErrorMessage(caught, vi.skills.saveSkillFailed));
    } finally {
      setSaveBusy(false);
    }
  }

  function openCreateForm() {
    setEditing(false);
    setDraftName("");
    setDraftDescription("");
    setDraftBody("");
    setFormOpen(true);
  }

  function openEditForm(skill: SkillSummary) {
    setEditing(true);
    setDraftName(skill.name);
    setDraftDescription(skill.description);
    setDraftBody("");
    setFormOpen(true);
  }

  if (!workspaceId) {
    return (
      <section className="panel" aria-label={vi.skills.ariaLabel} data-testid="skills-panel">
        <h2>{vi.skills.title}</h2>
        <p className="muted">{vi.skills.noWorkspace}</p>
      </section>
    );
  }

  return (
    <div className="ext-stack" data-testid="skills-panel">
      <section className="panel" aria-label={vi.skills.ariaLabel}>
        <div className="panel-heading">
          <div>
            <h2>{vi.skills.title}</h2>
            <p className="muted">{vi.skills.lead}</p>
          </div>
          <button type="button" className="ghost small" onClick={openCreateForm}>
            <Plus size={14} aria-hidden="true" />
            <span>{vi.skills.createButton}</span>
          </button>
        </div>

        {error ? <p className="error-text" role="alert">{error}</p> : null}
        {notice ? <p className="muted" role="status">{notice}</p> : null}
        {loading && skills.length === 0 ? <p className="muted">{vi.common.loading}</p> : null}

        <SkillsListSection
          skills={skills}
          busyKey={busyKey}
          onToggle={(skill, enabled) => void toggle(skill, enabled)}
          onEdit={openEditForm}
          onRemove={setRemoving}
        />
      </section>

      <section className="panel">
        <h2>{vi.skills.installTitle}</h2>
        <form className="ext-inline-form" onSubmit={(event) => void startPreview(event)}>
          <label className="ext-grow">
            <span className="visually-hidden">{vi.skills.sourceUrlLabel}</span>
            <input
              value={sourceUrl}
              placeholder={vi.skills.sourceUrlPlaceholder}
              aria-label={vi.skills.sourceUrlLabel}
              onChange={(event) => setSourceUrl(event.target.value)}
            />
          </label>
          <button
            type="submit"
            className="primary"
            data-testid="skill-preview-submit"
            disabled={previewBusy || sourceUrl.trim().length === 0}
          >
            {previewBusy ? vi.skills.previewLoading : vi.skills.previewButton}
          </button>
        </form>
      </section>

      {formOpen ? (
        <section className="panel" data-testid="skill-upsert-form">
          <h2>{editing ? vi.skills.formEditTitle(draftName) : vi.skills.formCreateTitle}</h2>
          <form className="settings-fields" onSubmit={(event) => void submitSkillForm(event)}>
            <label>
              <span>{vi.skills.nameLabel}</span>
              <input
                value={draftName}
                placeholder={vi.skills.namePlaceholder}
                readOnly={editing}
                onChange={(event) => setDraftName(event.target.value)}
              />
            </label>
            <label>
              <span>{vi.skills.descriptionLabel}</span>
              <input
                value={draftDescription}
                placeholder={vi.skills.descriptionPlaceholder}
                onChange={(event) => setDraftDescription(event.target.value)}
              />
            </label>
            {editing ? (
              <p className="error-text ext-full-span" role="alert">
                {vi.skills.editBodyWarning}
              </p>
            ) : null}
            <label className="ext-full-span">
              <span>{vi.skills.bodyLabel}</span>
              <textarea
                rows={5}
                value={draftBody}
                placeholder={vi.skills.bodyPlaceholder}
                onChange={(event) => setDraftBody(event.target.value)}
              />
            </label>
            <div className="ext-dialog-actions ext-full-span">
              <button
                type="button"
                className="ghost"
                onClick={() => setFormOpen(false)}
                disabled={saveBusy}
              >
                {vi.models.cancel}
              </button>
              <button
                type="submit"
                className="primary"
                disabled={saveBusy || !canSubmitSkill(editing, draftBody)}
              >
                {saveBusy ? vi.skills.savingSkill : vi.skills.saveSkill}
              </button>
            </div>
          </form>
        </section>
      ) : null}

      {preview ? (
        <SkillPreviewDialog
          preview={preview}
          onClose={() => setPreview(null)}
          onConfirmed={() => {
            setNotice(vi.skills.installDone(preview.name));
            setSourceUrl("");
            void reload();
          }}
        />
      ) : null}

      {removing ? (
        <SkillRemoveDialog
          skill={removing}
          onClose={() => setRemoving(null)}
          onRemoved={() => void reload()}
        />
      ) : null}
    </div>
  );
}
