import { File } from "lucide-react";
import type { FileChange, FileChangeKind } from "@/shared/api";
import { cx } from "@/shared/lib/cx";
import { baseName } from "@/shared/lib/format";
import css from "./FileList.module.css";

const KINDS: Record<FileChangeKind, string> = {
  created: "mới",
  modified: "đã sửa",
  deleted: "đã xóa",
  renamed: "đổi tên",
};

/** Files that an agent wrote, changed or removed. */
export const FileList = ({ files, onOpen }: {
  files: readonly Pick<FileChange, "path" | "kind">[];
  onOpen(path: string): void;
}) => (
  <ul className={css.files}>
    {files.map(({ path, kind }) => (
      <li key={path} title={path}>
        <button type="button" disabled={kind === "deleted"} onClick={() => onOpen(path)}>
          <File size={16} />
          <span className={cx(css.name, kind === "deleted" && css.gone)}>{baseName(path)}</span>
          <span className={css.kind}>{KINDS[kind]}</span>
        </button>
      </li>
    ))}
  </ul>
);
