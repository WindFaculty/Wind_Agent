import { describe, expect, it } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { NewSessionButton } from "../../app/Welcome";
import type { Method, MethodTypes } from "../../ipc/client";
import type { HostClient } from "../../ipc/host";
import { useCatalogStore } from "../../state/catalogStore";
import { createSessionWith } from "../../state/runtime";
import { useSessionStore } from "../../state/sessionStore";
import { DEFAULT_HOST_SETTINGS, useSettingsStore } from "../../state/settingsStore";
import { defaultWorkspaceLayout, useUiStore } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import {
  VmSessionFields,
  defaultSessionChoiceFor,
  defaultVmSessionChoice,
} from "./VmSessionFields";
import { vmText } from "./vmText";

function seedStores(defaultExecution?: "vm" | "host") {
  useSettingsStore.setState({
    settings: {
      ...DEFAULT_HOST_SETTINGS,
      ...(defaultExecution === undefined ? {} : { default_execution: defaultExecution }),
    },
    loaded: true,
    saving: false,
  });
  useCatalogStore.setState({
    models: [
      {
        provider_id: "mock",
        model_id: "mock-model",
        display_name: "Mock",
        free: true,
        protocol: "openai_chat",
        context_window: 128_000,
        supports_tools: true,
        supports_reasoning: false,
        has_key: true,
      },
    ],
  });
  useWorkspaceStore.setState({
    workspaces: {
      "ws-1": {
        workspaceId: "ws-1",
        name: "demo",
        root: "D:\\demo",
        storageMode: "app_data",
        locked: false,
        tree: {},
        treeLoading: {},
        treeError: {},
        expanded: {},
        sessions: [],
        sessionsLoading: false,
        nextSeq: 1,
        revision: 0,
      },
    },
    order: ["ws-1"],
    recent: [],
    activeWorkspaceId: "ws-1",
    activeSessionByWorkspace: {},
  });
  useSessionStore.setState({ sessions: {} });
  useUiStore.setState({
    ...defaultWorkspaceLayout(),
    activeWorkspaceId: "ws-1",
    openWorkspaceIds: ["ws-1"],
    layouts: {},
    hydrated: true,
    reviewTarget: null,
    outputs: {},
  });
}

describe("TC-G7-013 · Mặc định tạo phiên máy ảo và rơi về Host tự động", () => {
  it("defaultVmSessionChoice và form tạo phiên mặc định chọn máy ảo, có lựa chọn Host tự động", () => {
    expect(defaultVmSessionChoice.execution).toBe("vm");
    expect(defaultSessionChoiceFor(undefined).execution).toBe("vm");
    expect(defaultSessionChoiceFor("host").execution).toBe("host");

    const fieldsMarkup = renderToStaticMarkup(
      <VmSessionFields value={defaultVmSessionChoice} onChange={() => {}} />,
    );
    expect(fieldsMarkup).toContain(vmText.executionVmDefault);
    expect(fieldsMarkup).toContain(vmText.executionHostAuto);
    expect(fieldsMarkup).toMatch(/data-testid="session-execution-vm"[^>]*checked=""/);
    expect(fieldsMarkup).not.toMatch(/data-testid="session-execution-host"[^>]*checked=""/);

    seedStores(undefined);
    const welcomeMarkup = renderToStaticMarkup(
      <NewSessionButton workspaceId="ws-1" placement="welcome" />,
    );
    expect(welcomeMarkup).toMatch(/data-testid="session-execution-vm"[^>]*checked=""/);
  });

  it("createSessionWith mặc định gửi execution = vm và hỗ trợ chọn Host tự động", async () => {
    seedStores(undefined);
    const calls: Array<{ method: string; params: unknown }> = [];
    const fakeHost: HostClient = {
      mode: "mock",
      async call<M extends Method>(
        method: M,
        params: MethodTypes[M]["params"],
      ): Promise<MethodTypes[M]["result"]> {
        calls.push({ method: String(method), params });
        if (method === "session/new") {
          const p = params as MethodTypes["session/new"]["params"];
          return {
            session_id: `sess-${calls.length}`,
            execution: p.execution ?? "vm",
          } as MethodTypes[M]["result"];
        }
        throw new Error(`unexpected ${String(method)}`);
      },
      subscribe: () => () => {},
      pickFolder: async () => null,
    };

    const vmSessionId = await createSessionWith(fakeHost, "ws-1", "Phiên mặc định");
    expect(vmSessionId).toBe("sess-1");
    expect(calls[0]?.params).toMatchObject({ execution: "vm" });
    const vmSummary = useWorkspaceStore
      .getState()
      .workspaces["ws-1"]?.sessions.find((s) => s.session_id === vmSessionId);
    expect(vmSummary?.execution).toBe("vm");
    expect(vmSummary?.shared_vm).toBe(true);

    const hostSessionId = await createSessionWith(fakeHost, "ws-1", "Phiên host", {
      execution: "host",
      host_permission_mode: "auto",
    });
    expect(hostSessionId).toBe("sess-2");
    expect(calls[1]?.params).toMatchObject({
      execution: "host",
      host_permission_mode: "auto",
    });
    const hostSummary = useWorkspaceStore
      .getState()
      .workspaces["ws-1"]?.sessions.find((s) => s.session_id === hostSessionId);
    expect(hostSummary?.execution).toBe("host");
    expect(hostSummary?.shared_vm).toBeUndefined();
  });

  it("lưu thông báo rơi về Host tự động khi host trả fallback_reason", async () => {
    seedStores(undefined);
    const reason =
      "Không thể tạo phiên trong máy ảo (WHP không khả dụng). Phiên đã chuyển sang chế độ Host tự động.";
    const fakeHost: HostClient = {
      mode: "mock",
      async call<M extends Method>(method: M): Promise<MethodTypes[M]["result"]> {
        if (method === "session/new") {
          return {
            session_id: "sess-fallback",
            execution: "host",
            fallback_reason: reason,
          } as MethodTypes[M]["result"];
        }
        throw new Error(`unexpected ${String(method)}`);
      },
      subscribe: () => () => {},
      pickFolder: async () => null,
    };

    const sessionId = await createSessionWith(fakeHost, "ws-1");
    expect(sessionId).toBe("sess-fallback");
    expect(useSessionStore.getState().sessions[sessionId]?.fallbackNotice).toBe(reason);
    const summary = useWorkspaceStore
      .getState()
      .workspaces["ws-1"]?.sessions.find((s) => s.session_id === sessionId);
    expect(summary?.execution).toBe("host");
    expect(summary?.shared_vm).toBeUndefined();
  });
});
