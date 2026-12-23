// Added to every previewed HTML page: tells the embedding page what the user
// selects, and marks passages it sends back. Runs among untrusted page scripts,
// so the embedding page must treat every message as data.
(() => {
  const EXACT = 2000;
  const CONTEXT = 64;

  const collapse = (text) => text.replace(/\s+/g, " ");

  // Never leaves half of a surrogate pair.
  const head = (text, length) => {
    const cut = text.slice(0, length);
    return /[\uD800-\uDBFF]$/.test(cut) ? cut.slice(0, -1) : cut;
  };
  const tail = (text, length) => {
    const cut = text.slice(-length);
    return /^[\uDC00-\uDFFF]/.test(cut) ? cut.slice(1) : cut;
  };

  /** The quote of `text.slice(start, end)`, or `undefined` when only space. */
  function makeQuote(text, start, end) {
    const whole = collapse(text.slice(start, end)).trim();
    if (!whole) return undefined;
    const exact = head(whole, EXACT);
    const quote = { exact };
    const prefix = tail(collapse(text.slice(Math.max(0, start - 4 * CONTEXT), start)), CONTEXT);
    if (prefix) quote.prefix = prefix;
    // What follows a cut passage is not what follows the selection.
    const suffix = exact === whole ? head(collapse(text.slice(end, end + 4 * CONTEXT)), CONTEXT) : "";
    if (suffix) quote.suffix = suffix;
    return quote;
  }

  // Spacing differs between a page as written and as shown, so it is not compared.
  function squeeze(text) {
    let kept = "";
    const at = [];
    for (let index = 0; index < text.length; index++) {
      if (/\s/.test(text[index])) continue;
      kept += text[index];
      at.push(index);
    }
    return { kept, at };
  }

  /**
   * Where the quoted passage is in `text`, as `{start, end}`. A match inside
   * `within` beats any outside it; then the one whose surroundings agree most.
   */
  function locate(text, quote, within) {
    const hay = squeeze(text);
    const needle = squeeze(quote.exact).kept;
    if (!needle) return undefined;
    const prefix = squeeze(quote.prefix ?? "").kept;
    const suffix = squeeze(quote.suffix ?? "").kept;
    let best;
    let bestScore = -1;
    for (let from = hay.kept.indexOf(needle); from >= 0; from = hay.kept.indexOf(needle, from + 1)) {
      const to = from + needle.length;
      const start = hay.at[from];
      const end = hay.at[to - 1] + 1;
      let score = 0;
      while (score < prefix.length && hay.kept[from - 1 - score] === prefix.at(-1 - score)) score++;
      let after = 0;
      while (after < suffix.length && hay.kept[to + after] === suffix[after]) after++;
      score += after;
      if (within && start >= within.start && end <= within.end) score += 2 * CONTEXT + 1;
      if (score > bestScore) {
        best = { start, end };
        bestScore = score;
      }
    }
    return best;
  }

  // Outside a browser only the text functions exist, for the tests.
  if (typeof document === "undefined") {
    module.exports = { makeQuote, locate };
    return;
  }
  if (window.parent === window) return;

  const NAME = "windagent";
  const MARK = "data-windagent-mark";
  const HOVER = "data-windagent-hover";
  const SKIPPED = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE"]);
  const BLOCKS =
    "address,article,aside,blockquote,body,br,caption,dd,details,dialog,div,dl,dt,fieldset,figcaption," +
    "figure,footer,form,h1,h2,h3,h4,h5,h6,header,hr,li,main,nav,ol,p,pre,section,summary,table,tbody," +
    "td,tfoot,th,thead,tr,ul";

  const post = (message) => window.parent.postMessage(message, "*");

  const sheet = new CSSStyleSheet();
  sheet.replaceSync(
    `::highlight(${NAME}){background:rgba(255,212,0,.45)}` +
      `[${MARK}]{outline:2px solid rgb(230,170,0)!important}` +
      `[${HOVER}]{outline:2px dashed rgb(30,120,255)!important;cursor:crosshair!important}`,
  );
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];

  /** The visible text of the body, and where each text node starts in it. */
  function read() {
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, {
      acceptNode: (node) =>
        SKIPPED.has(node.parentElement?.tagName) ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT,
    });
    let text = "";
    let block;
    const nodes = [];
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const own = node.parentElement?.closest(BLOCKS);
      if (block && own !== block) text += "\n";
      block = own;
      nodes.push({ node, start: text.length });
      text += node.data;
    }
    return { text, nodes };
  }

  /** The part of the flat text that a range covers. */
  function spanOf(page, range) {
    let start;
    let end;
    for (const entry of page.nodes) {
      if (!range.intersectsNode(entry.node)) continue;
      start ??= entry.start + (entry.node === range.startContainer ? range.startOffset : 0);
      end = entry.start + (entry.node === range.endContainer ? range.endOffset : entry.node.length);
    }
    return start === undefined ? undefined : { start, end };
  }

  function rangeOf(page, { start, end }) {
    const point = (offset, isEnd) => {
      const entry = page.nodes.findLast((e) => (isEnd ? e.start < offset : e.start <= offset));
      return [entry.node, Math.min(offset - entry.start, entry.node.length)];
    };
    const range = document.createRange();
    range.setStart(...point(start, false));
    range.setEnd(...point(end, true));
    return range;
  }

  function selectorOf(element) {
    const steps = [];
    for (let node = element; node && node !== document.body; node = node.parentElement) {
      if (node.id && document.querySelectorAll(`#${CSS.escape(node.id)}`).length === 1) {
        return [`#${CSS.escape(node.id)}`, ...steps].join(" > ");
      }
      let index = 1;
      for (let other = node.previousElementSibling; other; other = other.previousElementSibling) {
        if (other.localName === node.localName) index++;
      }
      steps.unshift(`${CSS.escape(node.localName)}:nth-of-type(${index})`);
    }
    return ["body", ...steps].join(" > ");
  }

  function find(selector) {
    if (!selector) return null;
    try {
      return document.querySelector(selector);
    } catch {
      return null;
    }
  }

  const elementOf = (node) => (node instanceof Element ? node : node.parentElement);
  const boxOf = ({ x, y, width, height }) => ({ x, y, width, height });

  // What was last selected or picked: enough to report it again after a scroll.
  let current;
  let sent = JSON.stringify({ type: `${NAME}.selection` });
  let queued = false;

  function report() {
    queued = false;
    const message = { type: `${NAME}.selection` };
    if (current) {
      message.quote = current.quote;
      message.rect = boxOf(current.target.getBoundingClientRect());
    }
    const text = JSON.stringify(message);
    if (text !== sent) post(message);
    sent = text;
  }

  function schedule() {
    if (queued) return;
    queued = true;
    requestAnimationFrame(report);
  }

  function selected() {
    const selection = document.getSelection();
    current = undefined;
    if (selection && !selection.isCollapsed && selection.rangeCount) {
      const range = selection.getRangeAt(0).cloneRange();
      const page = read();
      const span = spanOf(page, range);
      const quote = span && makeQuote(page.text, span.start, span.end);
      const element = elementOf(range.commonAncestorContainer);
      if (quote && element) {
        quote.selector = selectorOf(element);
        current = { quote, target: range };
      }
    }
    schedule();
  }

  /** `id`, and either the highlighted range or the outlined element. */
  let marks = [];

  function highlight(items) {
    for (const mark of marks) mark.element?.removeAttribute(MARK);
    marks = [];
    const missing = [];
    const page = read();
    for (const { id, quote } of items) {
      const element = find(quote.selector);
      let range;
      if (quote.exact) {
        let within;
        if (element) {
          const whole = document.createRange();
          whole.selectNodeContents(element);
          within = spanOf(page, whole);
        }
        const span = locate(page.text, quote, within);
        if (span) range = rangeOf(page, span);
      }
      if (range && window.Highlight && CSS.highlights) {
        marks.push({ id, range });
      } else {
        const target = range ? elementOf(range.commonAncestorContainer) : !quote.exact && element;
        if (!target) {
          missing.push(id);
          continue;
        }
        target.setAttribute(MARK, "");
        marks.push({ id, element: target });
      }
    }
    if (window.Highlight && CSS.highlights) {
      CSS.highlights.set(NAME, new Highlight(...marks.flatMap((mark) => mark.range ?? [])));
    }
    if (missing.length) post({ type: `${NAME}.highlight.missing`, ids: missing });
  }

  function reveal(id) {
    const mark = marks.find((entry) => entry.id === id);
    const target = mark?.element ?? (mark && elementOf(mark.range.startContainer));
    target?.scrollIntoView({ block: "center", behavior: "smooth" });
  }

  let picking = false;
  let hovered;

  function hover(element) {
    hovered?.removeAttribute(HOVER);
    hovered = element;
    hovered?.setAttribute(HOVER, "");
  }

  function pick(element) {
    const range = document.createRange();
    range.selectNodeContents(element);
    const page = read();
    const span = spanOf(page, range);
    const quote = (span && makeQuote(page.text, span.start, span.end)) ?? { exact: "" };
    quote.selector = selectorOf(element);
    current = { quote, target: element };
    // Picking the same element again is a new choice.
    sent = undefined;
    report();
  }

  window.addEventListener("mouseover", (event) => picking && hover(event.target), true);
  for (const type of ["pointerdown", "pointerup", "mousedown", "mouseup", "click", "dblclick", "auxclick", "submit"]) {
    window.addEventListener(
      type,
      (event) => {
        if (picking) {
          event.preventDefault();
          event.stopImmediatePropagation();
          if (type === "click" && event.target instanceof Element) {
            hover(undefined);
            pick(event.target);
          }
        } else if (type === "click") {
          const hit = marks.find((mark) =>
            mark.element
              ? mark.element.contains(event.target)
              : [...mark.range.getClientRects()].some(
                  (r) =>
                    event.clientX >= r.left && event.clientX <= r.right &&
                    event.clientY >= r.top && event.clientY <= r.bottom,
                ),
          );
          if (hit) post({ type: `${NAME}.highlight.click`, id: hit.id });
        }
      },
      true,
    );
  }

  window.addEventListener("message", (event) => {
    if (event.source !== window.parent) return;
    const data = event.data;
    if (data?.type === `${NAME}.highlight` && Array.isArray(data.items)) {
      highlight(data.items.filter((item) => typeof item?.quote?.exact === "string"));
    } else if (data?.type === `${NAME}.pick`) {
      picking = data.on === true;
      if (!picking) hover(undefined);
    } else if (data?.type === `${NAME}.reveal`) {
      reveal(data.id);
    }
  });

  document.addEventListener("selectionchange", selected);
  window.addEventListener("scroll", () => current && schedule(), true);
  window.addEventListener("resize", () => current && schedule());

  const ready = () => {
    // The first segment is the ticket, which the embedding page must not need.
    const path = location.pathname.split("/").slice(2).map(decodeURIComponent).join("/");
    post({ type: `${NAME}.ready`, path });
  };
  if (document.readyState === "complete") ready();
  else window.addEventListener("load", ready);
})();
