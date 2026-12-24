// usage: node ts_truth.cjs <repo> <out.tsv>
const path = require("path"), fs = require("fs");
const repo = path.resolve(process.argv[2]), app = path.join(repo, "apps/desktop");
const ts = require(path.join(app, "node_modules/typescript"));
const files = require("child_process").execFileSync("git", ["ls-files", "apps/desktop", "tests", "scripts"], { cwd: repo, encoding: "utf8" })
  .split("\n").filter((f) => /\.(ts|tsx|js)$/.test(f) && !f.endsWith(".d.ts"));
const cfg = ts.getParsedCommandLineOfConfigFile(path.join(app, "tsconfig.json"), {}, { ...ts.sys, onUnRecoverableConfigFileDiagnostic() {} });
const program = ts.createProgram(files.map((f) => path.join(repo, f)), { ...cfg.options, noEmit: true, allowJs: true });
const checker = program.getTypeChecker();
const rel = (f) => path.relative(repo, f).split(path.sep).join("/");
const out = [];
for (const f of files) {
  const sf = program.getSourceFile(path.join(repo, f).split(path.sep).join("/"));
  if (!sf) continue;
  const lines = sf.text.split(/\r\n|\n/);
  const visit = (n) => {
    let callee;
    if (ts.isCallExpression(n) || ts.isNewExpression(n)) callee = n.expression;
    else if (ts.isJsxOpeningElement(n) || ts.isJsxSelfClosingElement(n)) callee = n.tagName;
    if (callee) {
      while (ts.isParenthesizedExpression(callee) || ts.isNonNullExpression(callee)) callee = callee.expression;
      const name = ts.isPropertyAccessExpression(callee) ? callee.name : callee;
      if (ts.isIdentifier(name) && !(!ts.isCallExpression(n) && !ts.isNewExpression(n) && /^[a-z]/.test(name.text) && callee === name)) {
        let s = checker.getSymbolAtLocation(name);
        if (s && s.flags & ts.SymbolFlags.Alias) s = checker.getAliasedSymbol(s);
        const d = s && (s.valueDeclaration || (s.declarations || [])[0]);
        const p = sf.getLineAndCharacterOfPosition(name.getStart(sf));
        const col = Buffer.byteLength(lines[p.line].slice(0, p.character)) + 1;
        let target = "?\t0\t?";
        if (d) {
          const t = d.getSourceFile(), tf = rel(t.fileName);
          target = tf.startsWith("..") || tf.includes("node_modules") ? "EXT\t0\t" + ts.SyntaxKind[d.kind]
            : `${tf}\t${t.getLineAndCharacterOfPosition((d.name || d).getStart(t)).line + 1}\t${ts.SyntaxKind[d.kind]}`;
        }
        out.push(`${f}\t${p.line + 1}\t${col}\t${name.text}\t${target}`);
      }
    }
    ts.forEachChild(n, visit);
  };
  visit(sf);
}
fs.writeFileSync(process.argv[3], out.join("\n"));
console.log(files.length, "files", out.length, "calls");
