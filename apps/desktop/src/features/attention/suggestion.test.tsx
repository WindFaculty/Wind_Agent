import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { vi } from "../../i18n/vi";
import { AttentionInbox } from "./AttentionSection";
import { buildSuggestionItems, type SuggestionAttentionItem } from "./attentionModel";

const strings = vi.attention;
const noop = () => {};
const ok = async () => ({});

const suggestion: SuggestionAttentionItem = {
  kind: "suggestion",
  key: "suggestion:lar-1:0",
  reportId: "lar-1",
  createdAt: 1_000,
  title: "Xem lại run đang kẹt",
  detail: "Run đang chờ quyết định của bạn.",
  refKind: "run",
  refId: "run-1",
};

test("buildSuggestionItems skips dismissed and non-ok reports", () => {
  const items = buildSuggestionItems([
    {
      id: "lar-1",
      created_ms: 100,
      trigger_kind: "schedule",
      status: "ok",
      summary: "",
      suggestions: [{ title: "A", detail: "d" }, { title: "B", detail: "d" }],
    },
    {
      id: "lar-2",
      created_ms: 200,
      trigger_kind: "manual",
      status: "ok",
      summary: "",
      dismissed_ms: 300,
      suggestions: [{ title: "C", detail: "d" }],
    },
    {
      id: "lar-3",
      created_ms: 300,
      trigger_kind: "manual",
      status: "failed",
      summary: "",
      suggestions: [{ title: "D", detail: "d" }],
    },
  ]);
  expect(items.map((item) => item.key)).toEqual([
    "suggestion:lar-1:0",
    "suggestion:lar-1:1",
  ]);
});

test("AttentionInbox renders read-only suggestions with open-run and dismiss", () => {
  const markup = renderToStaticMarkup(
    <AttentionInbox
      groups={{ gate: [], question: [], approval: [], stuck: [] }}
      decisions={[]}
      suggestions={[suggestion]}
      conflicts={{}}
      loaded
      failed={false}
      coordinatorEnabled
      savingToggle={false}
      onReload={noop}
      onToggleApprove={noop}
      onDismissConflict={noop}
      onResolveGate={ok}
      onReplyQuestion={ok}
      onDecideApproval={ok}
      onOpenRun={noop}
      onDismissSuggestion={noop}
    />,
  );
  expect(markup).toContain(strings.groups.suggestions);
  expect(markup).toContain(suggestion.title);
  expect(markup).toContain(suggestion.detail);
  expect(markup).toContain(strings.suggestion.badge);
  expect(markup).toContain(strings.suggestion.dismiss);
  expect(markup).toContain(strings.openRun);
  expect(markup).toContain('data-attention-kind="suggestion"');
  expect(markup).toContain(strings.badge(1));
  expect(markup).not.toContain(strings.empty);
});
