// Network-free LSP test peer. The supervisor owns this process and its stdio.
const fs = require("node:fs");
const { pathToFileURL, fileURLToPath } = require("node:url");
const { join } = require("node:path");

let buffered = Buffer.alloc(0);
const documents = new Map();
const range = { start: { line: 0, character: 0 }, end: { line: 0, character: 3 } };

function send(message) {
  const body = JSON.stringify({ jsonrpc: "2.0", ...message });
  process.stdout.write("Content-Length: " + Buffer.byteLength(body) + "\r\n\r\n" + body);
}

function fileUri(path) {
  return pathToFileURL(path).href;
}

function publish(uri, version, text) {
  const diagnostic = (message, severity = 1) => ({ range, message, severity, source: "fake" });
  const diagnostics = [diagnostic("existing error")];
  if (text.includes("new-error")) {
    diagnostics.push(
      diagnostic("new error one"),
      diagnostic("new error two"),
      diagnostic("new error three"),
      diagnostic("new error four"),
      diagnostic("warning", 2),
    );
  }
  // Exercise the Windows drive spelling returned by the PoC servers.
  const wireUri = uri.replace(/^file:\/\/\/([a-z]):\//i, (_, drive) => "file:///" + drive.toUpperCase() + "%3A/");
  const delay = text.includes("slow") ? 8000 : 120;
  setTimeout(() => send({ method: "textDocument/publishDiagnostics", params: { uri: wireUri, version, diagnostics } }), delay);
}

function handle({ method, id, params }) {
  const uri = params?.textDocument?.uri;
  let result;
  switch (method) {
    case "initialize":
      result = { capabilities: { positionEncoding: "utf-16", textDocumentSync: 1 }, serverInfo: { name: "fake-lsp", version: "fixture" } };
      break;
    case "workspace/didChangeConfiguration":
      send({ id: "configuration", method: "workspace/configuration", params: { items: [{ section: "typescript" }] } });
      return;
    case "textDocument/didOpen":
    case "textDocument/didChange": {
      const text = params.textDocument.text ?? params.contentChanges[0].text;
      documents.set(uri, text);
      publish(uri, params.textDocument.version, text);
      return;
    }
    case "textDocument/didClose":
      documents.delete(uri);
      fs.appendFileSync(join(process.cwd(), "lsp-closed.txt"), "closed\n");
      return;
    case "textDocument/definition":
      result = { uri, range };
      break;
    case "textDocument/references":
      result = Array.from({ length: 120 }, (_, line) => ({
        uri,
        range: { start: { line, character: 0 }, end: { line, character: 3 } },
      }));
      break;
    case "textDocument/implementation":
      result = [{ targetUri: uri, targetRange: range, targetSelectionRange: range }];
      break;
    case "textDocument/hover":
      if (documents.get(uri)?.includes("crash")) {
        process.exit(9);
      }
      result = { contents: { kind: "markdown", value: "hover PID " + process.pid + " " + "x".repeat(5000) } };
      break;
    case "textDocument/documentSymbol":
      result = [{ name: "fixture symbol", kind: 12, range, selectionRange: range }];
      break;
    case "workspace/symbol":
      result = [{ name: params.query, kind: 12, location: { uri: fileUri(join(process.cwd(), "a.ts")), range } }];
      break;
    case "textDocument/rename": {
      const edits = [{ range, newText: params.newName }];
      const target = params.newName === "outside" ? "../outside.ts"
        : params.newName === "protected" ? ".git/config.ts" : "b.ts";
      if (!documents.has(uri) || !fs.existsSync(fileURLToPath(uri))) process.exit(10);
      result = { changes: { [uri]: edits, [fileUri(join(process.cwd(), target))]: edits } };
      break;
    }
    case "shutdown":
      result = null;
      break;
    case "exit":
      process.exit(0);
      break;
    default:
      return;
  }
  send({ id, result });
}

process.stdin.on("data", (chunk) => {
  buffered = Buffer.concat([buffered, chunk]);
  while (true) {
    const end = buffered.indexOf("\r\n\r\n");
    if (end < 0) return;
    const length = Number(buffered.subarray(0, end).toString().match(/Content-Length: (\d+)/i)?.[1]);
    const frameEnd = end + 4 + length;
    if (!Number.isFinite(length) || buffered.length < frameEnd) return;
    const message = JSON.parse(buffered.subarray(end + 4, frameEnd));
    buffered = buffered.subarray(frameEnd);
    handle(message);
  }
});

