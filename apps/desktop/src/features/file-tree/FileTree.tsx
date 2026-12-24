import { ChevronDown, ChevronRight, File, FileLock, Globe } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { create } from "zustand";
import { findByName, recentChanges, useChanges, useFolder } from "@/entities/file";
import { useOpenNotes } from "@/entities/note";
import { useClient, type FileListEntry, type FileSearchMatch } from "@/shared/api";
import { useNow } from "@/shared/lib/clock";
import { cx } from "@/shared/lib/cx";
import { baseName } from "@/shared/lib/format";
import { Button } from "@/shared/ui/Button";
import { Pane } from "@/shared/ui/Pane";
import css from "./FileTree.module.css";

interface Tree {
  /** Open folders as `workspace:path`; kept while the user visits other pages. */
  open: ReadonlySet<string>;
  toggle(key: string): void;
}
const useTree = create<Tree>()((set) => ({
  open: new Set(),
  toggle: (key) =>
    set(({ open }) => {
      const next = new Set(open);
      if (!next.delete(key)) next.add(key);
      return { open: next };
    }),
}));

interface Shared {
  workspaceId: string;
  current: string | undefined;
  /** Word beside files that agents changed lately. */
  recent: ReadonlyMap<string, string>;
  noteCounts: ReadonlyMap<string, number>;
  onOpen(path: string): void;
}

const isPage = (path: string) => /\.html?$/i.test(path);

function FileRow({ path, secret = false, ignored = false, level, full = false, ...shared }: Shared & {
  path: string;
  secret?: boolean;
  ignored?: boolean;
  level: number;
  /** Shows where the file is, for a search result. */
  full?: boolean;
}) {
  const { current, recent, noteCounts, onOpen } = shared;
  const Icon = secret ? FileLock : isPage(path) ? Globe : File;
  const notes = noteCounts.get(path);
  return (
    <button
      type="button"
      className={cx(css.row, ignored && css.ignored)}
      style={{ paddingLeft: 10 + level * 17 }}
      title={secret ? "File này có thể chứa bí mật nên không mở được" : path}
      disabled={secret}
      aria-current={path === current || undefined}
      onClick={() => onOpen(path)}
    >
      <Icon size={16} />
      <span className={css.name}>
        {baseName(path)}
        {full && path.includes("/") && <small>{path.slice(0, path.lastIndexOf("/"))}</small>}
      </span>
      {recent.has(path) && <em>{recent.get(path)}</em>}
      {notes !== undefined && <em aria-label={`${notes} ghi chú`}>{notes}</em>}
    </button>
  );
}

function Folder({ path, level, ...shared }: Shared & { path: string; level: number }) {
  const state = useFolder({ workspaceId: shared.workspaceId, path });
  if (state.status === "loading") return <p className={css.hint}>Đang đọc thư mục.</p>;
  if (state.status === "error")
    return (
      <p className={css.hint} role="alert">
        {state.error.message} <Button onClick={state.retry}>Thử lại</Button>
      </p>
    );
  if (state.data.length === 0) return <p className={css.hint}>Thư mục trống.</p>;
  return (
    <ul>
      {state.data.map((entry) => (
        <li key={entry.path}>
          {entry.kind === "directory" ? (
            <FolderRow entry={entry} level={level} {...shared} />
          ) : (
            <FileRow {...shared} path={entry.path} secret={entry.is_secret} ignored={entry.is_ignored} level={level} />
          )}
        </li>
      ))}
    </ul>
  );
}

function FolderRow({ entry, level, ...shared }: Shared & { entry: FileListEntry; level: number }) {
  const key = `${shared.workspaceId}:${entry.path}`;
  const open = useTree((tree) => tree.open.has(key));
  const toggle = useTree((tree) => tree.toggle);
  const Arrow = open ? ChevronDown : ChevronRight;
  return (
    <>
      <button
        type="button"
        className={cx(css.row, entry.is_ignored && css.ignored)}
        style={{ paddingLeft: 10 + level * 17 }}
        aria-expanded={open}
        onClick={() => toggle(key)}
      >
        <Arrow size={16} />
        <span className={css.name}>{baseName(entry.path)}</span>
      </button>
      {open && <Folder {...shared} path={entry.path} level={level + 1} />}
    </>
  );
}

const TYPING_MS = 250;
const MAX_MATCHES = 100;

interface Found {
  names: string[];
  matches: FileSearchMatch[];
  complete: boolean;
}

function SearchResults({ words, ...shared }: Shared & { words: string }) {
  const client = useClient();
  const { workspaceId } = shared;
  const [state, setState] = useState<{ found?: Found; problem?: string }>({});
  useEffect(() => {
    const abort = new AbortController();
    const { signal } = abort;
    const timer = setTimeout(() => {
      Promise.all([
        findByName(client, workspaceId, words, signal),
        client.file.search({ workspace_id: workspaceId, query: words, max_results: MAX_MATCHES }, { signal }),
      ]).then(
        ([names, content]) =>
          setState({
            found: { names: names.found, matches: content.items, complete: names.complete && !content.truncated },
          }),
        (error: unknown) => {
          if (!signal.aborted) setState({ problem: error instanceof Error ? error.message : String(error) });
        },
      );
    }, TYPING_MS);
    return () => {
      clearTimeout(timer);
      abort.abort();
    };
  }, [client, workspaceId, words]);

  const { found, problem } = state;
  if (problem !== undefined)
    return (
      <p className={css.hint} role="alert">
        {problem}
      </p>
    );
  if (!found) return <p className={css.hint}>Đang tìm.</p>;
  if (found.names.length + found.matches.length === 0)
    return <p className={css.hint}>Không có file nào khớp với “{words}”.</p>;
  return (
    <>
      {found.names.length > 0 && (
        <section>
          <h3>Tên file</h3>
          {found.names.map((path) => (
            <FileRow key={path} {...shared} full path={path} level={0} />
          ))}
        </section>
      )}
      {found.matches.length > 0 && (
        <section>
          <h3>Trong nội dung</h3>
          {found.matches.map(({ path, line, preview }) => (
            <button key={`${path}:${line}`} type="button" className={css.match} title={path} onClick={() => shared.onOpen(path)}>
              <b>{baseName(path)}</b> <span>dòng {line}</span>
              <code>{preview}</code>
            </button>
          ))}
        </section>
      )}
      {!found.complete && <p className={css.hint}>Còn kết quả khác. Gõ thêm chữ để thu hẹp.</p>}
    </>
  );
}

/** The files of a project, with a search over names and contents. */
export function FileTree({ workspaceId, current, onOpen }: Pick<Shared, "workspaceId" | "current" | "onOpen">) {
  const [words, setWords] = useState("");
  const now = useNow();
  const changes = useChanges(workspaceId);
  const notes = useOpenNotes(workspaceId);
  const recent = useMemo(() => recentChanges(changes, now), [changes, now]);
  const noteCounts = useMemo(() => {
    const counts = new Map<string, number>();
    for (const { path } of notes) counts.set(path, (counts.get(path) ?? 0) + 1);
    return counts;
  }, [notes]);
  const shared = { workspaceId, current, recent, noteCounts, onOpen };
  const query = words.trim();
  return (
    <Pane side aria-label="Cây thư mục">
      <div className={css.search}>
        <input
          type="search"
          aria-label="Tìm file"
          placeholder="Tìm file"
          value={words}
          onChange={(event) => setWords(event.target.value)}
        />
      </div>
      <div className={css.list}>
        {query ? <SearchResults {...shared} words={query} /> : <Folder {...shared} path="" level={0} />}
      </div>
    </Pane>
  );
}
