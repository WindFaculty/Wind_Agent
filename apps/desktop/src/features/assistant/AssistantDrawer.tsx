import { X } from "lucide-react";
import { useEffect } from "react";
import { useAssistant } from "@/entities/assistant";
import { useClient } from "@/shared/api";
import { useNavigation } from "@/shared/navigation";
import { IconButton } from "@/shared/ui/Button";
import { Empty, Pane, PaneHead } from "@/shared/ui/Pane";
import css from "./Assistant.module.css";
import { Ask } from "./Ask";
import { Confirm } from "./Confirm";
import { Hero } from "./Hero";
import { History } from "./History";
import { Work } from "./Work";

/** The virtual assistant beside whatever page is open. It is not the main agent and has its own history. */
export function AssistantDrawer({ workspaceId, onClose }: { workspaceId: string | undefined; onClose(): void }) {
  const client = useClient();
  const sessionId = useNavigation((navigation) => navigation.sessionId);
  const assistant = useAssistant();

  useEffect(() => {
    const close = (event: KeyboardEvent) => {
      // Escape first closes what lies on top: a dialog or a list.
      if (event.key === "Escape" && !document.querySelector("dialog[open], :popover-open")) onClose();
    };
    addEventListener("keydown", close);
    return () => removeEventListener("keydown", close);
  }, [onClose]);

  // Lets the assistant know what "this project" means; without it the assistant still answers.
  useEffect(() => {
    if (!client.supports("assistant.context.set")) return;
    client.assistant.context
      .set({
        ...(workspaceId !== undefined && { workspace_id: workspaceId }),
        ...(sessionId !== undefined && { session_id: sessionId }),
      })
      .catch(() => {});
  }, [client, workspaceId, sessionId]);

  return (
    <Pane className={css.drawer} aria-label="Trợ lý ảo">
      <PaneHead title="Trợ lý ảo">
        <IconButton label="Đóng trợ lý ảo" onClick={onClose}>
          <X />
        </IconButton>
      </PaneHead>
      {assistant ? (
        <>
          <History view={assistant}>
            <Hero status={assistant.status} />
            <Work status={assistant.status} />
            {assistant.status.pending_confirm && <Confirm confirm={assistant.status.pending_confirm} />}
          </History>
          {/* Without a key nothing could answer; the panel above says what to do. */}
          {assistant.status.has_gemini_key && <Ask />}
        </>
      ) : (
        <Empty>Đang mở trợ lý ảo.</Empty>
      )}
    </Pane>
  );
}
