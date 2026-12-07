import type { ReviewState } from "../../generated/protocol";
import { vi } from "../../i18n/vi";

export function reviewStateLabel(state: ReviewState): string {
  return vi.review.states[state];
}
