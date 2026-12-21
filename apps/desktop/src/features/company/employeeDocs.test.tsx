import { expect, mock, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import type { HostClient } from "../../ipc/host";
import { vi } from "../../i18n/vi";
import { EmployeeDocsPanel } from "./EmployeeDocsPanel";

test("EmployeeDocsPanel renders heading, lead and hints container", () => {
  const host: Pick<HostClient, "call"> = { call: mock(async () => ({})) as never };
  const markup = renderToStaticMarkup(<EmployeeDocsPanel host={host} />);
  const strings = vi.company.docs;
  expect(markup).toContain("SOUL.md");
  expect(markup).toContain("MEMORY.md");
  expect(markup).toContain(strings.lead);
  expect(markup).toContain(strings.ariaLabel);
  expect(markup).toContain('data-testid="employee-docs-panel"');
});
