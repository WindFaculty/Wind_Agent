import { useState } from "react";
import type { LiveState } from "@/shared/api";

/** Keeps the last figures on screen while those of another range load. */
export function useKept<S>(state: LiveState<S>): LiveState<S> {
  const [kept, setKept] = useState(state);
  if (state.status !== "loading" && state !== kept) setKept(state);
  return state.status === "loading" ? kept : state;
}
