import { useEffect, useRef, useState } from "react";
import { monaco } from "./monaco";
import rustSample from "./sample.rs?raw";
import diffBefore from "./diff-before.ts.txt?raw";
import diffAfter from "./diff-after.ts.txt?raw";

type CodeEditor = ReturnType<typeof monaco.editor.create>;
type DiffEditor = ReturnType<typeof monaco.editor.createDiffEditor>;

const SAMPLE_URI = "file:///poc/sample.rs";
const DIFF_BEFORE_URI = "file:///poc/queue.v1.ts";
const DIFF_AFTER_URI = "file:///poc/queue.v2.ts";

function versions(model: monaco.editor.ITextModel): string {
  return `versionId=${model.getVersionId()} alternativeVersionId=${model.getAlternativeVersionId()}`;
}

export default function App() {
  const codeHost = useRef<HTMLDivElement>(null);
  const diffHost = useRef<HTMLDivElement>(null);
  const codeEditor = useRef<CodeEditor | null>(null);
  const diffEditor = useRef<DiffEditor | null>(null);
  const [eol, setEol] = useState("");
  const [log, setLog] = useState<string[]>([]);

  useEffect(() => {
    const editor = monaco.editor.create(codeHost.current!, {
      model: monaco.editor.createModel(rustSample, "rust", monaco.Uri.parse(SAMPLE_URI)),
      automaticLayout: true,
      minimap: { enabled: false },
      fontSize: 13,
    });
    const diff = monaco.editor.createDiffEditor(diffHost.current!, {
      renderSideBySide: true,
      readOnly: true,
      automaticLayout: true,
    });
    diff.setModel({
      original: monaco.editor.createModel(diffBefore, "typescript", monaco.Uri.parse(DIFF_BEFORE_URI)),
      modified: monaco.editor.createModel(diffAfter, "typescript", monaco.Uri.parse(DIFF_AFTER_URI)),
    });
    codeEditor.current = editor;
    diffEditor.current = diff;
    const sampleModel = editor.getModel();
    const diffModels = diff.getModel();
    setEol(JSON.stringify(sampleModel!.getEOL()));

    return () => {
      diff.dispose();
      diffModels?.original.dispose();
      diffModels?.modified.dispose();
      editor.dispose();
      sampleModel?.dispose();
      codeEditor.current = null;
      diffEditor.current = null;
    };
  }, []);

  function applyEdit() {
    const model = codeEditor.current?.getModel();
    if (!model) return;
    const before = versions(model);
    model.pushEditOperations(
      [],
      [{ range: new monaco.Range(1, 1, 1, 1), text: `// [PoC] chèn bằng pushEditOperations${model.getEOL()}` }],
      () => null,
    );
    setLog((lines) => [...lines, `edit ${before} -> ${versions(model)}`]);
  }

  function undo() {
    const editor = codeEditor.current;
    const model = editor?.getModel();
    if (!editor || !model) return;
    const before = versions(model);
    editor.trigger("poc", "undo", null);
    setLog((lines) => [...lines, `undo ${before} -> ${versions(model)}`]);
  }

  return (
    <div className="app">
      <div className="toolbar">
        <button onClick={applyEdit}>Apply edit (pushEditOperations)</button>
        <button onClick={undo}>Undo</button>
        <span>
          model EOL: <code id="eol">{eol}</code>
        </span>
      </div>
      <pre id="version-log">{log.length ? log.join("\n") : "—"}</pre>
      <div className="pane" ref={codeHost} />
      <div className="pane" ref={diffHost} />
    </div>
  );
}
