import { screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { renderWithProviders } from "../../test/render";
import { Badge, DataTable, EmptyState, KV, MetricCard, Modal, ReadingValue, StatusDot, Tabs, Tree } from "./index";
import { reading, unavailable } from "../types/common";
import { useState } from "react";

/**
 * Shared primitive smoke tests. These guard the vocabulary every feature
 * builds on; a feature test failing after a primitive break should find the
 * cause already isolated here.
 */
describe("primitives", () => {
  it("ReadingValue renders the value when available…", () => {
    renderWithProviders(<ReadingValue value={reading(42)} render={(value) => <span>{value}</span>} />);
    expect(screen.getByText("42")).toBeInTheDocument();
  });

  it("…and 'unknown' with the reason when unavailable — never 0", () => {
    renderWithProviders(<ReadingValue value={unavailable("no usage recorded")} render={() => <span>0</span>} />);
    expect(screen.getByText("unknown")).toBeInTheDocument();
    expect(screen.queryByText("0")).toBeNull();
  });

  it("renders badges, dots, KV and metric rows", () => {
    renderWithProviders(
      <div>
        <Badge tone="ok" dot>
          healthy
        </Badge>
        <StatusDot tone="bad" />
        <KV rows={[{ label: "Model", value: "deem" }, { label: "Tokens", value: "1.2K" }]} />
        <MetricCard label="Requests" value={12} sub="last 24h" />
      </div>,
    );
    expect(screen.getByText("healthy")).toBeInTheDocument();
    expect(screen.getByText("Model")).toBeInTheDocument();
    expect(screen.getByText("Requests")).toBeInTheDocument();
  });

  it("sorts DataTable rows through a sortable column", async () => {
    const user = userEvent.setup();
    renderWithProviders(
      <DataTable
        columns={[
          { key: "name", header: "Name", render: (row: { name: string }) => row.name, sortable: true, sortValue: (row) => row.name },
        ]}
        rows={[{ name: "beta" }, { name: "alpha" }]}
        rowKey={(row) => row.name}
      />,
    );
    await user.click(screen.getByRole("button", { name: /name/i }));
    const cells = screen.getAllByRole("cell").map((cell) => cell.textContent);
    expect(cells).toEqual(["alpha", "beta"]);
  });

  it("switches Tabs", async () => {
    const user = userEvent.setup();
    function Harness() {
      const [value, setValue] = useState("a");
      return (
        <div>
          <Tabs items={[{ id: "a", label: "Alpha" }, { id: "b", label: "Beta" }]} value={value} onValueChange={setValue} />
          <div>{value === "a" ? "panel-a" : "panel-b"}</div>
        </div>
      );
    }
    renderWithProviders(<Harness />);
    await user.click(screen.getByRole("tab", { name: "Beta" }));
    expect(screen.getByText("panel-b")).toBeInTheDocument();
  });

  it("expands and collapses Tree nodes", async () => {
    const user = userEvent.setup();
    renderWithProviders(
      <Tree
        defaultOpenDepth={1}
        nodes={[
          { id: "root", label: "Main Agent", children: [{ id: "child", label: "Writer" }] },
        ]}
      />,
    );
    expect(screen.getByText("Writer")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: /collapse/i }));
    expect(screen.queryByText("Writer")).toBeNull();
  });

  it("closes a Modal on Escape", async () => {
    const user = userEvent.setup();
    function Harness() {
      const [open, setOpen] = useState(true);
      return (
        <Modal open={open} onClose={() => setOpen(false)} title="Confirm">
          <span>body</span>
        </Modal>
      );
    }
    renderWithProviders(<Harness />);
    expect(screen.getByText("body")).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(screen.queryByText("body")).toBeNull();
  });

  it("renders EmptyState with its description", () => {
    renderWithProviders(<EmptyState title="Nothing" description="No data yet" />);
    expect(screen.getByText("Nothing")).toBeInTheDocument();
    expect(screen.getByText("No data yet")).toBeInTheDocument();
  });
});
