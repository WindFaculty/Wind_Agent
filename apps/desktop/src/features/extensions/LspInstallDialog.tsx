import { useRef } from "react";
import type { LspLanguage } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { lspKey, useHostStore } from "../../state/hostStore";
import { activeHost } from "../../state/runtime";
import { ModalDialog } from "./ModalDialog";
import { LSP_TARGETS, installLspServer, lspErrorMessage } from "./lspActions";

export function LspInstallDialogView({
  language,
  installing,
  error,
  onInstall,
  onClose,
}: {
  language: LspLanguage;
  installing: boolean;
  error?: string;
  onInstall: () => void;
  onClose: () => void;
}) {
  const primaryRef = useRef<HTMLButtonElement>(null);
  const info = LSP_TARGETS[language];
  const langName = vi.lsp.languages[language];

  return (
    <ModalDialog
      title={vi.lsp.promptTitle(langName)}
      busy={installing}
      onClose={onClose}
      initialFocusRef={primaryRef}
      testId="lsp-install-dialog"
    >
      <p>{vi.lsp.promptMissing(langName)}</p>
      {info.canDownload && info.version && info.profileSubdir ? (
        <p className="muted">
          {vi.lsp.promptTarget(info.serverId, info.version, info.profileSubdir)}
        </p>
      ) : (
        <p className="muted">{vi.lsp.promptRustNote}</p>
      )}
      {error ? (
        <p className="error-text" role="alert">
          {vi.lsp.installFailedWithReason(error)}
        </p>
      ) : null}
      <div className="ext-dialog-actions">
        <button
          type="button"
          className="ghost"
          ref={info.canDownload ? undefined : primaryRef}
          onClick={onClose}
          disabled={installing}
        >
          {vi.lsp.laterButton}
        </button>
        {info.canDownload ? (
          <button
            type="button"
            className="primary"
            ref={primaryRef}
            data-testid="lsp-install-confirm"
            disabled={installing}
            onClick={onInstall}
          >
            {installing
              ? vi.lsp.installing
              : error
                ? vi.lsp.retryButton
                : vi.lsp.installButton}
          </button>
        ) : null}
      </div>
    </ModalDialog>
  );
}

export function LspInstallDialog({
  workspaceId,
  language,
  onClose,
}: {
  workspaceId: string;
  language: LspLanguage;
  onClose: () => void;
}) {
  const installing = useHostStore((state) => state.lspInstalling[language] ?? false);
  const error = useHostStore((state) => state.lspPromptError[lspKey(workspaceId, language)]);
  const setLspInstalling = useHostStore((state) => state.setLspInstalling);
  const setLspPromptError = useHostStore((state) => state.setLspPromptError);
  const applyLspStatus = useHostStore((state) => state.applyLspStatus);
  const dismissLspPrompt = useHostStore((state) => state.dismissLspPrompt);

  const info = LSP_TARGETS[language];

  async function install() {
    if (installing || !info.canDownload) return;
    setLspInstalling(language, true);
    setLspPromptError(workspaceId, language, undefined);
    try {
      const result = await installLspServer(activeHost(), language);
      applyLspStatus({
        workspace_id: workspaceId,
        language,
        state: "stopped",
        server_path: result.path,
        version: result.version,
      });
      dismissLspPrompt(workspaceId, language);
    } catch (caught) {
      setLspPromptError(workspaceId, language, lspErrorMessage(caught));
    } finally {
      setLspInstalling(language, false);
    }
  }

  return (
    <LspInstallDialogView
      language={language}
      installing={installing}
      error={error}
      onInstall={() => void install()}
      onClose={onClose}
    />
  );
}
