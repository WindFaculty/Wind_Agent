import { mockTransport, MOCK_WORKSPACE_ID } from "../../src/mock";
import { contractSuite } from "./suite";

await contractSuite("bản giả lập", async (need) => {
  const { transport, control } = mockTransport({
    scenario: need === "approval" ? "approval" : "chat",
    // Workers have to stay running while the suite acts on them.
    speed: need === "orchestration" ? 5 : need === "run" ? 1 : 20,
  });
  return {
    transport,
    workspaceId: MOCK_WORKSPACE_ID,
    modelRef: { provider_id: "openrouter", model_id: "claude-sonnet" },
    restart: async () => {
      control.restart();
    },
    cleanup: () => control.disconnect(),
  };
});
