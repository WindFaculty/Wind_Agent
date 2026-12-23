import { mockTransport, MOCK_WORKSPACE_ID } from "../../src/mock";
import { contractSuite } from "./suite";

await contractSuite("bản giả lập", async (need) => {
  const { transport, control } = mockTransport({
    scenario: need === "approval" ? "approval" : "chat",
    speed: 20,
  });
  return {
    transport,
    workspaceId: MOCK_WORKSPACE_ID,
    modelRef: { provider_id: "openrouter", model_id: "claude-sonnet" },
    cleanup: () => control.disconnect(),
  };
});
