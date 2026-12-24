import type { ChangeNote } from "@/shared/api";
import type { Passage } from "../passage";

/** What every way of showing a file gives back to the viewer. */
export interface ViewProps {
  notes: ChangeNote[];
  /** Note to bring into view; a new object asks again. */
  reveal: { id: string } | undefined;
  onSelect(passage: Passage | undefined): void;
}
