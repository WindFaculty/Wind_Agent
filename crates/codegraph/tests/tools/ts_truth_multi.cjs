// usage: node ts_truth_multi.cjs <repo> <out.tsv>
// Generalised TypeScript truth checker for repositories with many tsconfigs.
const path = require("path"), fs = require("fs");
const repo = path.resolve(process.argv[2]);
const outPath = process.argv[3];
const ts = require("D:/code_ca_nhan/wa-wt/ci-main/apps/desktop/node_modules/typescript");
const { execFileSync } = require("child_process");
let listed;
try {
  listed = execFileSync("git", ["ls-files"], { cwd: repo, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });
} catch {
  listed = "";
}
const tracked = listed.split("\n").map((s) => s.trim()).filter(Boolean);
const sourceFiles = tracked.filter(
  (f) => /\.(ts|tsx|js|jsx|mjs|cjs)$/.test(f) && !f.endsWith(".d.ts") && !f.includes("node_modules/") && !f.startsWith("dist/") && !f.includes("/dist/"),
);
const configFiles = tracked.filter((f) => {
  const base = path.basename(f);
  return !f.includes("node_modules/") && (base === "jsconfig.json" || (base.startsWith("tsconfig") && base.endsWith(".json")));
});
const configRank = (f) => {
  const base = path.basename(f);
  if (base === "tsconfig.json") return 0;
  if (base === "jsconfig.json") return 0;
  if (base === "tsconfig.build.json" || base === "tsconfig.npm.json") return 9;
  return 2;
};
const dirOf = (f) => (f.includes("/") ? f.slice(0, f.lastIndexOf("/")) : "");
const configsByDir = new Map();
for (const f of configFiles) {
  const dir = dirOf(f);
  if (!configsByDir.has(dir)) configsByDir.set(dir, []);
  configsByDir.get(dir).push(f);
}
for (const list of configsByDir.values()) list.sort((a, b) => configRank(a) - configRank(b));
const nearestConfig = (file) => {
  let dir = dirOf(file);
  while (true) {
    if (configsByDir.has(dir)) return configsByDir.get(dir)[0];
    if (!dir) break;
    dir = dirOf(dir);
  }
  return null;
};
const groups = new Map();
for (const f of sourceFiles) {
  const cfg = nearestConfig(f) || "(none)";
  if (!groups.has(cfg)) groups.set(cfg, []);
  groups.get(cfg).push(f);
}
const toAbs = (f) => path.join(repo, f);
const rel = (f) => path.relative(repo, f).split(path.sep).join("/");
const out = [];
let unresolved = 0, total = 0, fileCount = 0;
const defaultOptions = {
  allowJs: true, checkJs: false, noEmit: true, skipLibCheck: true, target: ts.ScriptTarget.ES2022,
  module: ts.ModuleKind.ESNext, moduleResolution: ts.ModuleResolutionKind.Bundler, jsx: ts.JsxEmit.Preserve,
};
for (const [cfgFile, files] of groups) {
  let options = { ...defaultOptions };
  if (cfgFile !== "(none)") {
    try {
      const cfg = ts.getParsedCommandLineOfConfigFile(toAbs(cfgFile), {}, { ...ts.sys, onUnRecoverableConfigFileDiagnostic() {} });
      if (cfg && cfg.options) options = { ...cfg.options, ...defaultOptions, ...cfg.options, noEmit: true, allowJs: true, skipLibCheck: true };
    } catch {}
  }
  let program;
  try {
    program = ts.createProgram(files.map(toAbs), options);
  } catch {
    for (const f of files) total++;
    unresolved += files.length;
    continue;
  }
  const checker = program.getTypeChecker();
  for (const f of files) {
    const abs = toAbs(f);
    const sf = program.getSourceFile(abs) || program.getSourceFile(abs.split(path.sep).join("/"));
    if (!sf) continue;
    fileCount++;
    const lines = sf.text.split(/\r\n|\n/);
    const visit = (n) => {
      let callee;
      if (ts.isCallExpression(n) || ts.isNewExpression(n)) callee = n.expression;
      else if (ts.isJsxOpeningElement(n) || ts.isJsxSelfClosingElement(n)) callee = n.tagName;
      if (callee) {
        while (ts.isParenthesizedExpression(callee) || ts.isNonNullExpression(callee)) callee = callee.expression;
        const name = ts.isPropertyAccessExpression(callee) ? callee.name : callee;
        if (ts.isIdentifier(name) && !(!ts.isCallExpression(n) && !ts.isNewExpression(n) && /^[a-z]/.test(name.text) && callee === name)) {
          total++;
          let s = checker.getSymbolAtLocation(name);
          if (s && s.flags & ts.SymbolFlags.Alias) s = checker.getAliasedSymbol(s);
          const d = s && (s.valueDeclaration || (s.declarations || [])[0]);
          const p = sf.getLineAndCharacterOfPosition(name.getStart(sf));
          const col = Buffer.byteLength(lines[p.line].slice(0, p.character)) + 1;
          let target = "?\t0\t?";
          if (d) {
            const t = d.getSourceFile(), tf = rel(t.fileName);
            if (tf.startsWith("..") || tf.includes("node_modules")) {
              target = "EXT\t0\t" + ts.SyntaxKind[d.kind];
            } else {
              target = `${tf}\t${t.getLineAndCharacterOfPosition((d.name || d).getStart(t)).line + 1}\t${ts.SyntaxKind[d.kind]}`;
            }
          } else {
            unresolved++;
          }
          out.push(`${f}\t${p.line + 1}\t${col}\t${name.text}\t${target}`);
        }
      }
      ts.forEachChild(n, visit);
    };
    visit(sf);
  }
}
out.sort();
fs.writeFileSync(outPath, out.join("\n"));
console.log(`${groups.size} configs, ${fileCount}/${sourceFiles.length} files, ${out.length} calls, checker unresolved ${unresolved}/${total}`);
