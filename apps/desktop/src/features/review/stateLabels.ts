import type {
  ChangeSetFile,
  ChangeSource,
  FileChangeStatus,
  ReviewState,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";

export const FILE_STATUS_LETTERS: Record<FileChangeStatus, string> = {
  added: "A",
  modified: "M",
  deleted: "D",
  renamed: "R",
};

export function fileStatusLetter(status: FileChangeStatus): string {
  return FILE_STATUS_LETTERS[status];
}

export function reviewStateLabel(state: ReviewState): string {
  return vi.review.states[state];
}

export function sourceLabel(source: ChangeSource | string): string {
  switch (source) {
    case "agent":
      return vi.review.sourceAgent;
    case "subagent":
      return vi.review.sourceSubagent;
    case "external_agent":
      return vi.review.sourceExternal;
    case "user":
      return vi.review.sourceUser;
    case "revert":
      return vi.review.sourceRevert;
    default:
      return source;
  }
}

export function renameLabel(file: ChangeSetFile): string | null {
  return file.old_path ? vi.review.renamedFile(file.old_path, file.path) : null;
}
