import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { vi } from "../../i18n/vi";
import { VmAgentSteer } from "./VmAgentSteer";

test("VmAgentSteer hiện ô nhập và nút Gửi chỉ dẫn", () => {
  const html = renderToStaticMarkup(<VmAgentSteer sessionId="sess-mock-1" />);
  expect(html).toContain("vm-agent-steer");
  expect(html).toContain(vi.vmSteer.placeholder);
  expect(html).toContain(vi.vmSteer.send);
  expect(html).toContain(vi.vmSteer.label);
});
