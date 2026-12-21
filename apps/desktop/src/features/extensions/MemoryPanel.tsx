import { Bot, Pencil, Plus, RefreshCw, Sparkles, Trash2, Undo2, User } from "lucide-react";
import { useCallback, useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from "react";
import type {
  MemoryEntry,
  MemoryScope,
  MemorySource,
  MemoryUpkeepReport,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { memoryBatchKey, useHostStore } from "../../state/hostStore";
import { arrowTabIndex } from "../planning/RadioGroup";
import { ModalDialog } from "./ModalDialog";
import {
  deleteMemoryEntry,
  entriesForScope,
  formatUndoSummary,
  listMemories,
  listMemoryUpkeep,
  memoryErrorMessage,
  saveMemoryEntry,
  undoMemoryBatch,
} from "./memoryActions";

const SCOPES: MemoryScope[] = ["workspace", "user"];

function SourceIcon({ source }: { source: MemorySource }) {
  if (source === "extraction") return <Sparkles size={12} aria-hidden="true" />;
  if (source === "tool") return <Bot size={12} aria-hidden="true" />;
  return <User size={12} aria-hidden="true" />;
}

export function MemoryDeleteDialog({
  entry,
  workspaceId,
  onClose,
  onDeleted,
}: {
  entry: MemoryEntry;
  workspaceId: string;
  onClose: () => void;
  onDeleted: () => void;
}) {
  const confirmRef = useRef<HTMLButtonElement>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function confirm() {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      await deleteMemoryEntry(activeHost(), {
        scope: entry.scope,
        workspaceId,
        memoryId: entry.id,
      });
      onDeleted();
      onClose();
    } catch (caught) {
      setError(memoryErrorMessage(caught, vi.memory.actionFailed));
    } finally {
      setBusy(false);
    }
  }

  return (
    <ModalDialog
      title={vi.memory.deleteTitle}
      busy={busy}
      onClose={onClose}
      initialFocusRef={confirmRef}
      testId="memory-delete-dialog"
    >
      <p>{vi.memory.deleteBody}</p>
      <p className="muted">{entry.text}</p>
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
          {vi.memory.confirmDelete}
        </button>
      </div>
    </ModalDialog>
  );
}

export function MemoryCard({
  entry,
  workspaceId,
  onSaved,
  onRequestDelete,
}: {
  entry: MemoryEntry;
  workspaceId: string;
  onSaved: () => void;
  onRequestDelete: (entry: MemoryEntry) => void;
}) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(entry.text);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function save(event: FormEvent) {
    event.preventDefault();
    if (busy || draft.trim().length === 0) return;
    setBusy(true);
    setError(null);
    try {
      await saveMemoryEntry(activeHost(), {
        scope: entry.scope,
        workspaceId,
        memoryId: entry.id,
        text: draft.trim(),
      });
      setEditing(false);
      onSaved();
    } catch (caught) {
      setError(memoryErrorMessage(caught, vi.memory.actionFailed));
    } finally {
      setBusy(false);
    }
  }

  return (
    <li className="ext-card" data-testid={`memory-card-${entry.id}`}>
      <div className="ext-card-main">
        <div className="ext-card-head">
          <span className="ext-chip">
            <SourceIcon source={entry.source} />
            <span>{vi.memory.sources[entry.source]}</span>
          </span>
          {entry.is_new ? (
            <span className="ext-chip is-warn" data-testid={`memory-new-${entry.id}`}>
              <Sparkles size={12} aria-hidden="true" />
              <span>{vi.memory.newBadge}</span>
            </span>
          ) : null}
        </div>
        {editing ? (
          <form className="ext-stack" onSubmit={(event) => void save(event)}>
            <textarea
              rows={3}
              value={draft}
              aria-label={vi.memory.editButtonLabel(entry.text)}
              onChange={(event) => setDraft(event.target.value)}
            />
            <div className="ext-dialog-actions">
              <button
                type="button"
                className="ghost small"
                onClick={() => {
                  setEditing(false);
                  setDraft(entry.text);
                }}
                disabled={busy}
              >
                {vi.memory.cancelEdit}
              </button>
              <button type="submit" className="primary small" disabled={busy}>
                {vi.memory.saveEdit}
              </button>
            </div>
          </form>
        ) : (
          <p className="ext-memory-text">{entry.text}</p>
        )}
        {entry.evidence ? (
          <details className="ext-evidence">
            <summary>{vi.memory.evidenceToggle}</summary>
            <p className="muted">
              {vi.memory.evidencePrefix} {entry.evidence}
            </p>
          </details>
        ) : null}
        {error ? <p className="error-text" role="alert">{error}</p> : null}
      </div>
      {!editing ? (
        <div className="ext-card-actions">
          <button
            type="button"
            className="ghost small"
            aria-label={vi.memory.editButtonLabel(entry.text)}
            onClick={() => {
              setDraft(entry.text);
              setEditing(true);
            }}
          >
            <Pencil size={12} aria-hidden="true" />
            <span>{vi.memory.editButton}</span>
          </button>
          <button
            type="button"
            className="ghost small danger"
            aria-label={vi.memory.deleteButtonLabel(entry.text)}
            onClick={() => onRequestDelete(entry)}
          >
            <Trash2 size={12} aria-hidden="true" />
            <span>{vi.memory.deleteButton}</span>
          </button>
        </div>
      ) : null}
    </li>
  );
}


export function MemoryUpkeepCard({
  report,
  busy,
  onUndo,
}: {
  report: MemoryUpkeepReport;
  busy?: boolean;
  onUndo?: (report: MemoryUpkeepReport) => void;
}) {
  const strings = vi.memory.upkeep;
  return (
    <div className="ext-upkeep" data-testid="memory-upkeep-report">
      <div className="ext-upkeep-head">
        <strong>{strings.title}</strong>
        <span className="ext-chip" data-testid="memory-upkeep-status">
          {strings.status[report.status]}
        </span>
      </div>
      <p className="muted">{report.summary}</p>
      {report.diff && report.diff.length > 0 ? (
        <ul className="ext-upkeep-diff">
          {report.diff.map((item, index) => (
            <li key={`${item.memory_id}-${index}`} data-testid="memory-upkeep-diff-item">
              <span className="ext-chip">
                {item.kind === "retired" ? strings.retired : strings.merged}
              </span>
              <p>
                <span className="muted">{strings.before}: </span>
                {item.before}
              </p>
              {item.after ? (
                <p>
                  <span className="muted">{strings.after}: </span>
                  {item.after}
                </p>
              ) : null}
              {item.reason ? <p className="muted">{strings.reason(item.reason)}</p> : null}
            </li>
          ))}
        </ul>
      ) : null}
      {report.skipped && report.skipped.length > 0 ? (
        <p className="muted">{strings.skippedCount(report.skipped.length)}</p>
      ) : null}
      {report.batch_id && report.status === "applied" ? (
        report.undone ? (
          <p className="muted" role="status">
            {strings.undone}
          </p>
        ) : (
          <button
            type="button"
            className="ghost small"
            data-testid="memory-upkeep-undo"
            disabled={busy}
            onClick={() => onUndo?.(report)}
          >
            <Undo2 size={12} aria-hidden="true" />
            <span>{busy ? strings.undoing : strings.undo}</span>
          </button>
        )
      ) : null}
    </div>
  );
}

export function MemoryPanel({ workspaceId }: { workspaceId?: string }) {
  const memoryRevision = useHostStore((state) => state.memoryRevision);
  const memoryBatches = useHostStore((state) => state.memoryBatches);
  const clearMemoryBatch = useHostStore((state) => state.clearMemoryBatch);
  const [scope, setScope] = useState<MemoryScope>("workspace");
  const [entries, setEntries] = useState<MemoryEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [newText, setNewText] = useState("");
  const [addBusy, setAddBusy] = useState(false);
  const [undoBusy, setUndoBusy] = useState(false);
  const [upkeepReports, setUpkeepReports] = useState<MemoryUpkeepReport[]>([]);
  const [upkeepBusy, setUpkeepBusy] = useState(false);
  const [deleting, setDeleting] = useState<MemoryEntry | null>(null);
  const workspaceRef = useRef(workspaceId);
  const seenForRef = useRef<string | undefined>(undefined);
  const scopeRefs = useRef<Array<HTMLButtonElement | null>>([]);

  useEffect(() => {
    workspaceRef.current = workspaceId;
    setEntries([]);
    setDeleting(null);
  }, [workspaceId]);

  const reload = useCallback(
    async (markSeen = false) => {
      if (!workspaceId) return;
      const targetWorkspaceId = workspaceId;
      setLoading(true);
      setError(null);
      try {
        const next = await listMemories(activeHost(), targetWorkspaceId, markSeen);
        if (workspaceRef.current !== targetWorkspaceId) return;
        setEntries(next);
      } catch {
        if (workspaceRef.current !== targetWorkspaceId) return;
        setError(vi.memory.loadFailed);
      } finally {
        if (workspaceRef.current === targetWorkspaceId) setLoading(false);
      }
    },
    [workspaceId],
  );

  useEffect(() => {
    if (!workspaceId) return;
    // Mark seen only when the panel opens for a workspace; live MemoryUpdated
    // reloads and CRUD reloads must not consume the 'Mới' badges.
    const markSeen = seenForRef.current !== workspaceId;
    if (markSeen) seenForRef.current = workspaceId;
    void reload(markSeen);
  }, [reload, memoryRevision, workspaceId]);

  const loadUpkeep = useCallback(async () => {
    if (!workspaceId) return;
    const targetWorkspaceId = workspaceId;
    try {
      const reports = await listMemoryUpkeep(activeHost(), {
        scope,
        workspaceId: targetWorkspaceId,
        limit: 5,
      });
      if (workspaceRef.current !== targetWorkspaceId) return;
      setUpkeepReports(reports);
    } catch {
      if (workspaceRef.current === targetWorkspaceId) setUpkeepReports([]);
    }
  }, [scope, workspaceId]);

  useEffect(() => {
    void loadUpkeep();
  }, [loadUpkeep, memoryRevision]);

  async function addEntry(event: FormEvent) {
    event.preventDefault();
    if (!workspaceId || addBusy || newText.trim().length === 0) return;
    setAddBusy(true);
    setError(null);
    setNotice(null);
    try {
      await saveMemoryEntry(activeHost(), {
        scope,
        workspaceId,
        text: newText.trim(),
      });
      setNewText("");
      await reload();
    } catch (caught) {
      setError(memoryErrorMessage(caught, vi.memory.actionFailed));
    } finally {
      setAddBusy(false);
    }
  }

  async function undoBatch(batchId: string) {
    if (!workspaceId || undoBusy) return;
    setUndoBusy(true);
    setError(null);
    setNotice(null);
    try {
      const result = await undoMemoryBatch(activeHost(), {
        scope,
        workspaceId,
        batchId,
      });
      await reload();
      // Set the outcome after reloading: reload clears the error first, so
      // setting it before would hide the conflict list before paint.
      if (result.conflicts.length > 0) {
        setError(formatUndoSummary(result));
      } else {
        setNotice(formatUndoSummary(result));
        clearMemoryBatch(scope, workspaceId);
      }
    } catch (caught) {
      setError(memoryErrorMessage(caught, vi.memory.actionFailed));
    } finally {
      setUndoBusy(false);
    }
  }

  async function undoUpkeep(report: MemoryUpkeepReport) {
    if (!workspaceId || upkeepBusy || !report.batch_id) return;
    setUpkeepBusy(true);
    setError(null);
    setNotice(null);
    try {
      const result = await undoMemoryBatch(activeHost(), {
        scope,
        workspaceId,
        batchId: report.batch_id,
      });
      await reload();
      await loadUpkeep();
      if (result.conflicts.length > 0) {
        setError(vi.memory.upkeep.undoConflicts(result.conflicts));
      } else if (result.undone) {
        setNotice(vi.memory.upkeep.undoDone);
      } else {
        setNotice(vi.memory.undoNothing);
      }
    } catch (caught) {
      setError(memoryErrorMessage(caught, vi.memory.actionFailed));
    } finally {
      setUpkeepBusy(false);
    }
  }

  function handleTabKeyDown(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    const nextIndex = arrowTabIndex(event.key, index, SCOPES.length);
    if (nextIndex === null) return;
    event.preventDefault();
    const nextScope = SCOPES[nextIndex];
    if (nextScope) setScope(nextScope);
    scopeRefs.current[nextIndex]?.focus();
  }

  if (!workspaceId) {
    return (
      <section className="panel" aria-label={vi.memory.ariaLabel} data-testid="memory-panel">
        <h2>{vi.memory.title}</h2>
        <p className="muted">{vi.skills.noWorkspace}</p>
      </section>
    );
  }

  const scopedEntries = entriesForScope(entries, scope);
  const batch = memoryBatches[memoryBatchKey(scope, workspaceId)];
  const upkeep = upkeepReports[0];

  return (
    <section className="panel" aria-label={vi.memory.ariaLabel} data-testid="memory-panel">
      <div className="panel-heading">
        <div>
          <h2>{vi.memory.title}</h2>
          <p className="muted">{vi.memory.lead}</p>
        </div>
        <button
          type="button"
          className="ghost small"
          onClick={() => void reload()}
          disabled={loading}
        >
          <RefreshCw size={13} aria-hidden="true" />
          <span>{vi.memory.refresh}</span>
        </button>
      </div>

      <div className="segmented" role="tablist" aria-label={vi.memory.ariaLabel}>
        {SCOPES.map((candidate, index) => (
          <button
            key={candidate}
            ref={(element) => {
              scopeRefs.current[index] = element;
            }}
            type="button"
            role="tab"
            aria-selected={scope === candidate}
            data-testid={`memory-scope-${candidate}`}
            className={`ghost small${scope === candidate ? " is-active" : ""}`}
            onClick={() => setScope(candidate)}
            onKeyDown={(event) => handleTabKeyDown(event, index)}
          >
            {vi.memory.scopes[candidate]}
          </button>
        ))}
      </div>

      {batch ? (
        <div className="ext-batch-bar" data-testid="memory-undo-bar" role="status">
          <span>{vi.memory.batchSummary(batch.batchId, batch.count)}</span>
          <button
            type="button"
            className="ghost small"
            data-testid="memory-undo-button"
            disabled={undoBusy}
            onClick={() => void undoBatch(batch.batchId)}
          >
            <Undo2 size={12} aria-hidden="true" />
            <span>{undoBusy ? vi.memory.undoing : vi.memory.undoBatch}</span>
          </button>
        </div>
      ) : null}

      {upkeep ? (
        <MemoryUpkeepCard
          report={upkeep}
          busy={upkeepBusy}
          onUndo={(report) => void undoUpkeep(report)}
        />
      ) : null}

      <form className="ext-inline-form" onSubmit={(event) => void addEntry(event)}>
        <label className="ext-grow">
          <span className="visually-hidden">{vi.memory.addLabel}</span>
          <input
            value={newText}
            aria-label={vi.memory.addLabel}
            placeholder={vi.memory.addPlaceholder}
            onChange={(event) => setNewText(event.target.value)}
          />
        </label>
        <button
          type="submit"
          className="primary"
          disabled={addBusy || newText.trim().length === 0}
        >
          <Plus size={14} aria-hidden="true" />
          <span>{addBusy ? vi.memory.adding : vi.memory.addButton}</span>
        </button>
      </form>

      {error ? <p className="error-text" role="alert">{error}</p> : null}
      {notice ? <p className="muted" role="status">{notice}</p> : null}
      {loading && scopedEntries.length === 0 ? <p className="muted">{vi.common.loading}</p> : null}
      {!loading && scopedEntries.length === 0 ? <p className="muted">{vi.memory.empty}</p> : null}

      {scopedEntries.length > 0 ? (
        <ul className="ext-card-list">
          {scopedEntries.map((entry) => (
            <MemoryCard
              key={entry.id}
              entry={entry}
              workspaceId={workspaceId}
              onSaved={() => void reload()}
              onRequestDelete={setDeleting}
            />
          ))}
        </ul>
      ) : null}

      {deleting ? (
        <MemoryDeleteDialog
          entry={deleting}
          workspaceId={workspaceId}
          onClose={() => setDeleting(null)}
          onDeleted={() => void reload()}
        />
      ) : null}
    </section>
  );
}
