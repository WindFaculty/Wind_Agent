import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { Markdown } from "./Markdown";

test("raw HTML in streamed Markdown is escaped, never rendered", () => {
  const markup = renderToStaticMarkup(
    Markdown({ text: "<script>alert('x')</script>\n\n<img src=x onerror=\"alert(1)\">" }),
  );
  expect(markup).not.toContain("<script");
  expect(markup).not.toContain("<img");
  expect(markup).toContain("&lt;script&gt;");
});

test("fenced code is escaped and headings/lists/inline code still render", () => {
  const markup = renderToStaticMarkup(
    Markdown({
      text: [
        "# Tiêu đề",
        "",
        "- một",
        "- hai",
        "",
        "Đoạn có `inline`.",
        "",
        "```ts",
        'const html = "<script>";',
        "```",
      ].join("\n"),
    }),
  );
  expect(markup).toContain("<h1>");
  expect(markup).toContain("<ul>");
  expect(markup).toContain("<li>");
  expect(markup).toContain("<code>inline</code>");
  expect(markup).toContain("&lt;script&gt;");
  expect(markup).not.toContain("<script");
});
