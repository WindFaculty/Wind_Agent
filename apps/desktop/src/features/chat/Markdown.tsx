import { Check, Copy } from "lucide-react";
import { createElement, useState, type ReactNode } from "react";
import { vi } from "../../i18n/vi";

interface InlineState {
  nodes: ReactNode[];
  buffer: string;
}

function flush(state: InlineState): void {
  if (state.buffer.length > 0) {
    state.nodes.push(state.buffer);
    state.buffer = "";
  }
}

function renderInline(text: string, keyPrefix: string): ReactNode[] {
  const state: InlineState = { nodes: [], buffer: "" };
  let index = 0;
  let key = 0;

  function emit(node: ReactNode): void {
    flush(state);
    state.nodes.push(node);
  }

  while (index < text.length) {
    const rest = text.slice(index);
    const code = /^`([^`]+)`/.exec(rest);
    if (code) {
      emit(<code key={`${keyPrefix}-code-${key}`}>{code[1]}</code>);
      key += 1;
      index += code[0].length;
      continue;
    }
    const bold = /^\*\*([^*]+)\*\*/.exec(rest);
    if (bold) {
      emit(<strong key={`${keyPrefix}-bold-${key}`}>{renderInline(bold[1] ?? "", `${keyPrefix}-b${key}`)}</strong>);
      key += 1;
      index += bold[0].length;
      continue;
    }
    const italic = /^\*([^*]+)\*/.exec(rest);
    if (italic) {
      emit(<em key={`${keyPrefix}-em-${key}`}>{renderInline(italic[1] ?? "", `${keyPrefix}-e${key}`)}</em>);
      key += 1;
      index += italic[0].length;
      continue;
    }
    state.buffer += text[index] ?? "";
    index += 1;
  }
  flush(state);
  return state.nodes;
}

function isBlockStart(line: string): boolean {
  return (
    line.startsWith("```") ||
    /^#{1,6}\s+/.test(line) ||
    /^\s*[-*]\s+/.test(line) ||
    /^\s*\d+\.\s+/.test(line)
  );
}

function CodeBlock({ code, language }: { code: string; language: string }) {
  const [copied, setCopied] = useState(false);

  async function copy() {
    try {
      await navigator.clipboard.writeText(code);
      setCopied(true);
    } catch {
      setCopied(false);
    }
  }

  const copyButton = (
    <button
      type="button"
      className="ghost icon-button code-copy"
      data-testid="copy-code"
      aria-label={vi.markdown.copy}
      title={vi.markdown.copy}
      onClick={() => void copy()}
    >
      {copied ? <Check size={13} aria-hidden="true" /> : <Copy size={13} aria-hidden="true" />}
    </button>
  );

  return (
    <div className="code-block-wrap">
      {language ? (
        <div className="code-block-header">
          <span>{language}</span>
          {copyButton}
        </div>
      ) : (
        copyButton
      )}
      <pre className="code-block" data-language={language || undefined}>
        <code>{code}</code>
      </pre>
    </div>
  );
}

function renderBlocks(text: string): ReactNode[] {
  const lines = text.split(/\r?\n/);
  const blocks: ReactNode[] = [];
  let index = 0;
  let key = 0;

  while (index < lines.length) {
    const line = lines[index] ?? "";
    if (line.trim() === "") {
      index += 1;
      continue;
    }

    if (line.startsWith("```")) {
      const language = line.slice(3).trim();
      const code: string[] = [];
      index += 1;
      while (index < lines.length && !(lines[index] ?? "").startsWith("```")) {
        code.push(lines[index] ?? "");
        index += 1;
      }
      if (index < lines.length) index += 1;
      blocks.push(<CodeBlock key={`code-${key}`} code={code.join("\n")} language={language} />);
      key += 1;
      continue;
    }

    const heading = /^(#{1,6})\s+(.*)$/.exec(line);
    if (heading) {
      const level = Math.min(6, Math.max(1, heading[1]?.length ?? 1));
      blocks.push(
        createElement(
          `h${level}`,
          { key: `heading-${key}` },
          renderInline(heading[2] ?? "", `h-${key}`),
        ),
      );
      key += 1;
      index += 1;
      continue;
    }

    if (/^\s*[-*]\s+/.test(line)) {
      const items: string[] = [];
      while (index < lines.length && /^\s*[-*]\s+/.test(lines[index] ?? "")) {
        items.push((lines[index] ?? "").replace(/^\s*[-*]\s+/, ""));
        index += 1;
      }
      blocks.push(
        <ul key={`ul-${key}`}>
          {items.map((item, itemIndex) => (
            <li key={`li-${itemIndex}`}>{renderInline(item, `li-${key}-${itemIndex}`)}</li>
          ))}
        </ul>,
      );
      key += 1;
      continue;
    }

    if (/^\s*\d+\.\s+/.test(line)) {
      const items: string[] = [];
      while (index < lines.length && /^\s*\d+\.\s+/.test(lines[index] ?? "")) {
        items.push((lines[index] ?? "").replace(/^\s*\d+\.\s+/, ""));
        index += 1;
      }
      blocks.push(
        <ol key={`ol-${key}`}>
          {items.map((item, itemIndex) => (
            <li key={`li-${itemIndex}`}>{renderInline(item, `oli-${key}-${itemIndex}`)}</li>
          ))}
        </ol>,
      );
      key += 1;
      continue;
    }

    const paragraph: string[] = [];
    while (index < lines.length) {
      const current = lines[index] ?? "";
      if (current.trim() === "" || isBlockStart(current)) break;
      paragraph.push(current);
      index += 1;
    }
    blocks.push(<p key={`p-${key}`}>{renderInline(paragraph.join(" "), `p-${key}`)}</p>);
    key += 1;
  }

  return blocks;
}

/**
 * Small Markdown renderer for streaming messages. It builds React nodes only:
 * raw HTML is always rendered as text (React escapes it), never injected.
 */
export function Markdown({ text }: { text: string }) {
  return <div className="markdown">{renderBlocks(text)}</div>;
}
