import type { Transport } from "../transport";
import { MockHost, type MockControl, type MockOptions } from "./server";

export type { ScenarioName } from "./scenarios";
export type { MockControl, MockOptions } from "./server";
export { MOCK_WORKSPACE_ID } from "./state";

/** A host that lives in memory and behaves like the real one. */
export function mockTransport(options?: MockOptions): { transport: Transport; control: MockControl } {
  const { transport, control } = new MockHost(options);
  return { transport, control };
}
