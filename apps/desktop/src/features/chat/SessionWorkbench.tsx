import { type ReactNode } from "react";
import { Group, Panel, Separator } from "react-resizable-panels";
import { useVmResources } from "../vm/useVmResources";
import type { VmStatusHook } from "../vm/useVmStatus";
import { WorkbenchLeftStage } from "./WorkbenchLeftStage";
import { WorkbenchRightPane } from "./WorkbenchRightPane";
import { WorkbenchVmDock } from "./WorkbenchVmDock";
import "./workbench.css";

export interface SessionWorkbenchProps {
  workspaceId: string;
  sessionId: string;
  active: boolean;
  turnCount: number;
  vmStatusHook: VmStatusHook;
  sharedVm?: boolean;
  renderChatStream: () => ReactNode;
}

/**
 * Bàn làm việc phiên 3 vùng:
 * - Trái: màn hình trực tiếp xem agent thao tác trong máy ảo (noVNC / lệnh / terminal / hội thoại / sync) + Composer
 * - Phải: mục tiêu, tiến độ 7 pha phân tích, todo list, spec, scratchpad, kiểm chứng, review và thông số token/model
 * - Dưới: thanh thông tin & cấu hình máy ảo trực tiếp kèm ngăn cấu hình mở rộng.
 */
export function SessionWorkbench({
  workspaceId,
  sessionId,
  active,
  turnCount,
  vmStatusHook,
  sharedVm,
  renderChatStream,
}: SessionWorkbenchProps) {
  const vmResources = useVmResources(active ? sessionId : null);

  return (
    <div className="wb-root" data-testid="session-workbench">
      <div className="wb-main">
        <Group orientation="horizontal" className="wb-split-group">
          <Panel
            id={`wb-left-${sessionId}`}
            className="wb-split-pane wb-split-pane-left"
            defaultSize="60%"
            minSize={320}
            groupResizeBehavior="preserve-relative-size"
          >
            <WorkbenchLeftStage
              workspaceId={workspaceId}
              sessionId={sessionId}
              vmStatus={vmStatusHook.status}
              vmError={vmStatusHook.error}
              turnCount={turnCount}
              renderChatStream={renderChatStream}
            />
          </Panel>

          <Separator className="resize-handle wb-split-handle" />

          <Panel
            id={`wb-right-${sessionId}`}
            className="wb-split-pane wb-split-pane-right"
            defaultSize="40%"
            minSize={280}
            groupResizeBehavior="preserve-relative-size"
          >
            <WorkbenchRightPane workspaceId={workspaceId} sessionId={sessionId} />
          </Panel>
        </Group>
      </div>

      <WorkbenchVmDock
        sessionId={sessionId}
        status={vmStatusHook.status}
        statusError={vmStatusHook.error}
        cpuHistory={vmStatusHook.cpuHistory}
        ramHistory={vmStatusHook.ramHistory}
        resources={vmResources.resources}
        resourcesError={vmResources.error}
        sharedVm={sharedVm}
        onReloadStatus={vmStatusHook.reload}
        onReloadResources={vmResources.reload}
      />
    </div>
  );
}
