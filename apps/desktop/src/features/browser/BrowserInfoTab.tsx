import {
  CheckCircle2,
  CircleSlash,
  Globe,
  PauseCircle,
  Play,
  ShieldAlert,
  Square,
  UserCheck,
  XCircle,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { BrowserRunState, PermissionDecision } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { useBrowserStore } from "../../state/browserStore";
import { activeHost } from "../../state/runtime";
import { useSessionStore, type PendingPermission } from "../../state/sessionStore";
import { answerPermission, browserAskDetails } from "../permissions/permissionActions";
import { FrameLoader } from "./frameLoader";

const STATE_ICONS: Record<BrowserRunState, typeof Play> = {
  running: Play,
  waiting_owner: ShieldAlert,
  paused: PauseCircle,
  closed: CircleSlash,
};

function BrowserAskHighlight({ pending }: { pending: PendingPermission }) {
  const [busy, setBusy] = useState(false);
  const details = browserAskDetails(pending.request);
  if (!details) return null;

  async function respond(decision: PermissionDecision) {
    if (busy) return;
    setBusy(true);
    try {
      await answerPermission(activeHost(), pending.request, decision);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div
      className="browser-ask-item"
      data-testid="browser-pending-ask"
      data-category={pending.request.category}
    >
      <div className="browser-ask-head">
        <strong>{details.categoryLabel}</strong>
      </div>
      <p className="browser-ask-reason">{details.reason}</p>
      {details.origin ? (
        <div className="browser-ask-field">
          <span className="muted">{vi.permissions.origin}</span>
          <code data-testid="browser-ask-origin">{details.origin}</code>
        </div>
      ) : null}
      <div className="browser-ask-field">
        <span className="muted">{vi.permissions.action}</span>
        <code data-testid="browser-ask-action">{details.action}</code>
      </div>
      <div className="browser-ask-actions">
        <button
          type="button"
          className="primary small"
          data-testid="browser-ask-allow"
          disabled={busy}
          onClick={() => void respond("allow_once")}
        >
          {vi.permissions.allowOnce}
        </button>
        <button
          type="button"
          className="ghost small"
          data-testid="browser-ask-deny"
          disabled={busy}
          onClick={() => void respond("deny")}
        >
          {vi.permissions.deny}
        </button>
      </div>
    </div>
  );
}

export function BrowserInfoTab({ sessionId }: { sessionId?: string }) {
  const browser = useBrowserStore((state) =>
    sessionId ? state.bySession[sessionId] : undefined,
  );
  const sessionSteps = useSessionStore((state) =>
    sessionId ? state.sessions[sessionId]?.browserSteps : undefined,
  );
  const permissions = useSessionStore((state) =>
    sessionId ? state.sessions[sessionId]?.permissions : undefined,
  );

  const [frameUrl, setFrameUrl] = useState<string | null>(null);
  const [frameError, setFrameError] = useState(false);
  const [busyAction, setBusyAction] = useState<"takeover" | "resume" | "stop" | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const loaderRef = useRef<FrameLoader | null>(null);

  useEffect(() => {
    if (!sessionId || !sessionSteps || sessionSteps.length === 0) return;
    useBrowserStore.getState().syncStepsFromSession(sessionId, sessionSteps);
  }, [sessionId, sessionSteps]);

  useEffect(() => {
    const loader = new FrameLoader({
      readBlob: (params) => activeHost().call("blob/read", params),
      onUrl: (url) => {
        setFrameError(false);
        setFrameUrl(url);
      },
      onError: () => {
        setFrameError(true);
      },
    });
    loaderRef.current = loader;
    return () => {
      loader.dispose();
      loaderRef.current = null;
      setFrameUrl(null);
    };
  }, [sessionId]);

  useEffect(() => {
    loaderRef.current?.requestFrame(browser?.frame);
  }, [sessionId, browser?.frame]);

  if (!sessionId) {
    return <p className="muted">{vi.info.noSession}</p>;
  }

  const steps = browser?.steps ?? [];
  const pendingBrowserAsks = Object.values(permissions ?? {}).filter(
    (entry) => browserAskDetails(entry.request) !== null,
  );

  if (!browser && pendingBrowserAsks.length === 0) {
    return (
      <p className="muted" data-testid="browser-empty">
        {vi.info.noBrowser}
      </p>
    );
  }

  const state: BrowserRunState = browser?.state ?? "closed";
  const StateIcon = STATE_ICONS[state];
  const runId = browser?.runId;
  const canTakeover = Boolean(runId) && state !== "paused" && state !== "closed";
  const canResume = Boolean(runId) && (state === "paused" || state === "waiting_owner");
  const canStop = Boolean(runId) && state !== "closed";

  async function runControl(kind: "takeover" | "resume" | "stop") {
    if (!sessionId || !runId || busyAction !== null) return;
    setBusyAction(kind);
    setActionError(null);
    try {
      const store = useBrowserStore.getState();
      const host = activeHost();
      if (kind === "takeover") await store.takeover(host, sessionId, runId);
      else if (kind === "resume") await store.resume(host, sessionId, runId);
      else await store.stop(host, sessionId, runId);
    } catch {
      setActionError(vi.browser.actionFailed);
    } finally {
      setBusyAction(null);
    }
  }

  return (
    <div className="browser-info" data-testid="browser-info-tab">
      <header className="browser-info-head">
        <div className="browser-info-title-row">
          <Globe size={14} aria-hidden="true" className="browser-globe-icon" />
          <strong className="browser-page-title" data-testid="browser-title">
            {browser?.title?.trim() || vi.browser.untitled}
          </strong>
          <span
            className={`browser-state-badge browser-state-${state}`}
            data-testid="browser-state-badge"
            data-state={state}
          >
            <StateIcon size={12} aria-hidden="true" />
            <span>{vi.browser.states[state]}</span>
          </span>
        </div>
        {browser?.url ? (
          <div className="browser-page-url" data-testid="browser-url" title={browser.url}>
            {browser.url}
          </div>
        ) : null}
      </header>

      <div className="browser-controls">
        <button
          type="button"
          className="small"
          data-testid="browser-takeover"
          disabled={!canTakeover || busyAction !== null}
          onClick={() => void runControl("takeover")}
        >
          <UserCheck size={13} aria-hidden="true" />
          <span>{vi.browser.takeover}</span>
        </button>
        <button
          type="button"
          className="small"
          data-testid="browser-resume"
          disabled={!canResume || busyAction !== null}
          onClick={() => void runControl("resume")}
        >
          <Play size={13} aria-hidden="true" />
          <span>{vi.browser.resume}</span>
        </button>
        <button
          type="button"
          className="ghost small"
          data-testid="browser-stop"
          disabled={!canStop || busyAction !== null}
          onClick={() => void runControl("stop")}
        >
          <Square size={13} aria-hidden="true" />
          <span>{vi.browser.stop}</span>
        </button>
      </div>
      {actionError ? <p className="error-text">{actionError}</p> : null}

      {pendingBrowserAsks.length > 0 ? (
        <section className="browser-asks" data-testid="browser-pending-asks">
          <h4 className="info-section-title">{vi.browser.pendingAsks}</h4>
          {pendingBrowserAsks.map((pending) => (
            <BrowserAskHighlight key={pending.request.request_id} pending={pending} />
          ))}
        </section>
      ) : null}

      <div className="browser-live-frame" data-testid="browser-live-view">
        {frameUrl ? (
          <img
            src={frameUrl}
            alt={vi.browser.liveViewAlt}
            className="browser-live-image"
            data-testid="browser-live-image"
          />
        ) : (
          <p className="muted browser-frame-placeholder">
            {frameError ? vi.browser.frameError : vi.browser.noFrame}
          </p>
        )}
      </div>

      <section className="browser-steps-section">
        <h4 className="info-section-title">{vi.browser.stepLog}</h4>
        {steps.length === 0 ? (
          <p className="muted">{vi.browser.noSteps}</p>
        ) : (
          <ul className="browser-step-log" data-testid="browser-step-log">
            {steps.map(({ seq, step }) => (
              <li
                key={seq}
                className={`browser-step-item${step.ok ? "" : " is-failed"}`}
                data-testid="browser-step-item"
              >
                <div className="browser-step-head">
                  <span className="browser-step-num">
                    {vi.browser.stepNumber(Number(step.step))}
                  </span>
                  <code className="browser-step-action">{step.action}</code>
                  {step.target ? (
                    <code className="browser-step-target" title={step.target}>
                      {step.target}
                    </code>
                  ) : null}
                  <span className={`browser-step-ok${step.ok ? " is-ok" : " is-fail"}`}>
                    {step.ok ? (
                      <CheckCircle2 size={12} aria-hidden="true" />
                    ) : (
                      <XCircle size={12} aria-hidden="true" />
                    )}
                    <span>{step.ok ? vi.browser.stepOk : vi.browser.stepFailed}</span>
                  </span>
                </div>
                <div className="browser-step-url" title={step.url}>
                  {step.url}
                </div>
                {step.note ? <div className="browser-step-note">{step.note}</div> : null}
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}
