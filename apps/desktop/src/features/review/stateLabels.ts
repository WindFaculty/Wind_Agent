import type { ChangeSetFile, ReviewState } from "../../generated/protocol";
import { vi } from "../../i18n/vi";

export function reviewStateLabel(state: ReviewState): string {
  return vi.review.states[state];
}

export function renameLabel(file: ChangeSetFile): string | null {
  return file.old_path ? vi.review.renamedFile(file.old_path, file.path) : null;
}
