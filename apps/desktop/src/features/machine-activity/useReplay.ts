import { useEffect, useState } from "react";
import type { VmActivity } from "@/shared/api";

const STEP_MS = 900;

/**
 * The action at or before `index` that has a picture of the screen. Where each
 * session has a screen of its own, only pictures of the same session count.
 */
export function frameAt(list: readonly VmActivity[], index: number, ownScreens: boolean): VmActivity | undefined {
  const session = list[index]?.session_id;
  return list
    .slice(0, index + 1)
    .findLast((entry) => entry.frame !== undefined && (!ownScreens || entry.session_id === session));
}

/** A position in the activity. While none is picked it stays on the newest entry. */
export function useReplay(list: readonly VmActivity[]) {
  const [pickedId, setPickedId] = useState<string>();
  const [playing, setPlaying] = useState(false);
  const last = list.length - 1;
  const at = pickedId === undefined ? -1 : list.findIndex((entry) => entry.activity_id === pickedId);
  const following = at < 0;
  const index = following ? last : at;

  function seek(next: number) {
    setPickedId(next >= last ? undefined : list[next]?.activity_id);
  }
  const step = playing && !following ? index + 1 : undefined;
  useEffect(() => {
    if (step === undefined) return;
    const timer = setTimeout(() => {
      if (step >= last) setPlaying(false);
      seek(step);
    }, STEP_MS);
    return () => clearTimeout(timer);
    // One timer per step; new activity while it runs must not restart it.
  }, [step]);

  return {
    index,
    following,
    playing,
    seek: (next: number) => {
      setPlaying(false);
      seek(next);
    },
    follow: () => {
      setPlaying(false);
      setPickedId(undefined);
    },
    toggle: () => {
      // Played from the end, it starts over.
      if (!playing && following) seek(0);
      setPlaying(!playing && last > 0);
    },
  };
}
