// Minimal DOM shim to exercise the template's render path without a browser.
// Catches the class of bug that syntax checking misses: null lookups, wrong
// property access, a filter that references an element before it exists.
//
// Usage: node docs/audit/template-check.js [file.html]
// Defaults to the template itself. Pass a rendered report to check that the
// report -- not just the template -- survives the same render path. Every
// expectation below is derived from the report's own `audit-data` block, so
// the same file checks the sample template and a real capability audit.
const fs = require("fs");

const target = process.argv[2] || "docs/audit/report-template.html";
const html = fs.readFileSync(target, "utf8");
const jsonSrc = html.match(/<script type="application\/json" id="audit-data">([\s\S]*?)<\/script>/)[1];
const jsSrc = html.match(/<script>([\s\S]*?)<\/script>/g).pop().replace(/^<script>|<\/script>$/g, "");

let failures = [];
function check(name, fn) {
  try { const r = fn(); console.log(`  ok   ${name}${r ? " — " + r : ""}`); }
  catch (e) { failures.push(name + ": " + e.message); console.log(`  FAIL ${name} — ${e.message}`); }
}

function makeEl(id) {
  const listeners = {};
  return {
    id, _html: "", textContent: "", value: "", style: {}, dataset: {},
    classList: { toggle() {}, add() {}, remove() {} },
    get innerHTML() { return this._html; },
    set innerHTML(v) {
      this._html = v;
      // The filter bar is built by innerHTML, so #q only exists afterwards.
      if (String(v).includes('id="q"')) els.set("q", makeEl("q"));
    },
    addEventListener(t, f) { (listeners[t] = listeners[t] || []).push(f); },
    _fire(t, ev) { (listeners[t] || []).forEach(f => f(Object.assign({ target: this }, ev))); },
    closest() { return null; },
    getAttribute() { return null; }, setAttribute() {},
    querySelectorAll() { return []; },
  };
}

// A <tbody> that builds row stubs from the markup written into it, so the
// template's filter logic sees the same shape a browser would give it.
function makeTbody() {
  let rows = [];
  return {
    _html: "",
    get innerHTML() { return this._html; },
    set innerHTML(v) {
      this._html = v;
      const sevs = String(v).match(/data-sev="([a-z]+)"/g) || [];
      rows = sevs.map(m => {
        const sev = m.match(/data-sev="([a-z]+)"/)[1];
        const text = m.replace(/<[^>]+>/g, " ");
        return { dataset: { sev }, textContent: (text + " ").repeat(3), style: {} };
      });
    },
    get rows() { return rows; },
  };
}

const els = new Map();
const realIds = [
  "audit-data", "brand", "eyebrow", "title", "lede", "meta", "scopeWrap", "scope",
  "tiles", "barstat", "toc", "corrections", "lesson", "tree", "cratemap", "mapLoc",
  "mapTests", "cards", "themes", "risks", "filters", "nomatch", "strengths",
  "recs", "method", "limits", "footer", "themebtn", "progress",
  "q", "s1sub", "s2sub", "s3sub", "s4sub", "s5sub", "s6sub", "s7sub", "s8sub", "s9sub",
];
realIds.forEach(id => els.set(id, makeEl(id)));
els.get("audit-data").textContent = jsonSrc;

const riskTbody = makeTbody();
els.get("risks").tBodies = [riskTbody];
els.get("cratemap").tBodies = [makeTbody()];
const tbody = riskTbody;

global.document = {
  title: "",
  documentElement: {
    _attrs: {},
    getAttribute(k) { return this._attrs[k] ?? null; },
    setAttribute(k, v) { this._attrs[k] = v; },
  },
  getElementById: id => (els.has(id) ? els.get(id) : null),
  querySelectorAll: () => [],
};
global.window = global;
global.matchMedia = () => ({ matches: false, addEventListener() {} });
global.addEventListener = () => {};
global.IntersectionObserver = function () { return { observe() {} }; };
global.scrollY = 0;
global.innerHeight = 800;

console.log("Chay script cua template...");
try {
  new Function(jsSrc)();
  console.log("  ok   script chay het, khong nem loi\n");
} catch (e) {
  console.log(`  FAIL script nem loi: ${e.message}\n`);
  failures.push("script: " + e.message);
}

console.log("Kiem tra ket qua render:");
const rowCount = (tbody.innerHTML.match(/<tr data-sev=/g) || []).length;
check("sổ rủi ro render đủ dòng", () => {
  const D = JSON.parse(jsonSrc);
  if (rowCount !== D.risks.length) throw new Error(`${rowCount} dòng, cần ${D.risks.length}`);
  return `${rowCount} dòng`;
});
check("ô số có nội dung", () => {
  if (!els.get("tiles")._html.includes("class=\"tile\"")) throw new Error("tiles rong");
  return (els.get("tiles")._html.match(/class="tile"/g) || []).length + " ô";
});
check("thẻ crate render", () => {
  const D = JSON.parse(jsonSrc);
  if (!D.crates.length) throw new Error("audit-data không có crate nào");
  const missing = D.crates.filter(c => !els.get("cards")._html.includes(c.name));
  if (missing.length) throw new Error(`${missing.length} crate không render: ${missing.map(c => c.name).join(", ")}`);
  return `${D.crates.length} thẻ`;
});
check("mục lục render", () => {
  const n = (els.get("toc")._html.match(/<li>/g) || []).length;
  if (n !== 9) throw new Error(`${n} mục, cần 9`);
  return `${n} mục`;
});
check("bộ lọc có đủ 5 nút + ô tìm", () => {
  const n = (els.get("filters")._html.match(/data-f=/g) || []).length;
  if (n !== 5) throw new Error(`${n} nút, cần 5`);
  if (!els.get("filters")._html.includes('id="q"')) throw new Error("thiếu #q");
  return "5 nút + #q";
});
check("đính chính render", () => {
  const D = JSON.parse(jsonSrc);
  if (!D.corrections.length) return "0 đính chính (không cần render)";
  if (!els.get("corrections")._html.includes("finding crit")) throw new Error("rong");
  return `${D.corrections.length} mục`;
});
check("tiêu đề + commit vào DOM", () => {
  const D = JSON.parse(jsonSrc);
  if (document.title !== D.title) throw new Error(`title sai: "${document.title}" != "${D.title}"`);
  if (!els.get("meta").textContent.includes(D.commit)) throw new Error(`meta không có commit ${D.commit}`);
  return els.get("meta").textContent;
});
check("thanh trên suy ra rủi ro cao", () => {
  const b = els.get("barstat")._html;
  if (!b.includes("rủi ro cao")) throw new Error("thiếu nhãn");
  return b.replace(/<[^>]+>/g, " ").replace(/\s+/g, " ").trim();
});
check("lọc theo từ khoá ẩn/hiện dòng", () => {
  const q = els.get("q");
  const rows = riskTbody.rows;
  q.value = "không tồn tại abcxyz";
  q._fire("input", { target: q });
  const hidden = rows.filter(r => r.style.display === "none").length;
  if (hidden !== rows.length) throw new Error(`chỉ ẩn ${hidden}/${rows.length}`);
  if (els.get("nomatch").style.display !== "block") throw new Error("chưa hiện #nomatch");
  q.value = "";
  q._fire("input", { target: q });
  const shown = rows.filter(r => r.style.display === "" ).length;
  if (shown !== rows.length) throw new Error(`xóa lọc còn ${shown}/${rows.length} hiện`);
  if (els.get("nomatch").style.display !== "none") throw new Error("#nomatch chưa ẩn lại");
  return `${rows.length} dòng, lọc đúng cả hai chiều`;
});
check("lọc theo mức", () => {
  const filters = els.get("filters");
  const btn = { dataset: { f: "crit" }, setAttribute() {}, tagName: "BUTTON" };
  // The template's handler uses e.target.closest(".fbtn"); emulate a real hit.
  filters._fire("click", { target: { closest: () => btn } });
  const rows = riskTbody.rows;
  // Count what is actually *shown*, not merely "not wrong": a filter that hid
  // everything would also pass the weaker check.
  const shown = rows.filter(r => r.style.display !== "none");
  const leaked = shown.filter(r => r.dataset.sev !== "crit");
  if (leaked.length) throw new Error(`${leaked.length} dòng mức khác vẫn hiện`);
  const want = JSON.parse(jsonSrc).risks.filter(r => r.sev === "crit").length;
  if (shown.length !== want) throw new Error(`còn ${shown.length} dòng, dữ liệu có ${want} dòng crit`);
  return `còn đúng ${shown.length}/${rows.length} dòng mức crit`;
});
check("nút lọc đếm đúng số dòng", () => {
  const D = JSON.parse(jsonSrc);
  const want = { all: D.risks.length };
  ["crit", "high", "med", "good"].forEach(s => { want[s] = D.risks.filter(r => r.sev === s).length; });
  const html = els.get("filters")._html;
  const bad = [];
  ["all", "crit", "high", "med", "good"].forEach(f => {
    const m = html.match(new RegExp(`data-f="${f}"[^>]*>.*?<b>(\\d+)</b>`));
    if (!m) return bad.push(`${f}: không có số`);
    else if (+m[1] !== want[f]) bad.push(`${f}: hiện ${m[1]}, dữ liệu có ${want[f]}`);
  });
  if (bad.length) throw new Error(bad.join("; "));
  return `all ${want.all}, crit ${want.crit}, high ${want.high}, med ${want.med}, good ${want.good}`;
});

console.log("");
if (failures.length) { console.log("KET QUA: " + failures.length + " loi"); process.exit(1); }
console.log("KET QUA: tat ca kiem tra deu dat");
