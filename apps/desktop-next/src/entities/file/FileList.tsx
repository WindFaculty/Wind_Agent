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
export const FileList = ({ files }: { files: readonly Pick<FileChange, "path" | "kind">[] }) => (
  <ul className={css.files}>
    {files.map((file) => (
      <li key={file.path} title={file.path}>
        <File size={16} />
        <span className={cx(css.name, file.kind === "deleted" && css.gone)}>{baseName(file.path)}</span>
        <span className={css.kind}>{KINDS[file.kind]}</span>
      </li>
    ))}
  </ul>
);
