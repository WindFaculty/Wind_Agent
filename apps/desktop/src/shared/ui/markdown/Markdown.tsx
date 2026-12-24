import { memo, useMemo, type JSX } from "react";
import css from "./Markdown.module.css";
import { parseMarkdown, type Block, type Inline } from "./parse";

const Spans = ({ of }: { of: Inline[] }) =>
  of.map((span, index) => {
    switch (span.type) {
      case "text":
        return span.text;
      case "code":
        return <code key={index}>{span.text}</code>;
      case "strong":
        return <strong key={index}><Spans of={span.children} /></strong>;
      case "em":
        return <em key={index}><Spans of={span.children} /></em>;
      case "link":
        return <a key={index} href={span.href} target="_blank" rel="noreferrer"><Spans of={span.children} /></a>;
    }
  });

function BlockView({ block }: { block: Block }) {
  switch (block.type) {
    case "heading": {
      const Tag = `h${block.level}` as keyof JSX.IntrinsicElements & `h${number}`;
      return <Tag><Spans of={block.children} /></Tag>;
    }
    case "paragraph":
      return <p><Spans of={block.children} /></p>;
    case "code":
      return <pre data-language={block.language || undefined}>{block.text}</pre>;
    case "quote":
      return <blockquote><Blocks of={block.children} /></blockquote>;
    case "list": {
      const items = block.items.map((item, index) => <li key={index}><Spans of={item} /></li>);
      return block.ordered ? <ol start={block.start}>{items}</ol> : <ul>{items}</ul>;
    }
    case "table":
      return (
        <table>
          <thead><tr>{block.head.map((cell, index) => <th key={index}><Spans of={cell} /></th>)}</tr></thead>
          <tbody>
            {block.rows.map((row, index) => (
              <tr key={index}>{row.map((cell, column) => <td key={column}><Spans of={cell} /></td>)}</tr>
            ))}
          </tbody>
        </table>
      );
  }
}

const Blocks = ({ of }: { of: Block[] }) => of.map((block, index) => <BlockView key={index} block={block} />);

/** `page` uses the size and margins of a document, otherwise those of a chat message. */
export const Markdown = memo(function Markdown({ text, page = false }: { text: string; page?: boolean }) {
  const blocks = useMemo(() => parseMarkdown(text), [text]);
  return <div className={page ? css.page : css.message}><Blocks of={blocks} /></div>;
});
