/**
 * Minimal timeline visualization: one row per track, clips as blocks placed
 * proportionally on a shared 0..total scale. Plain divs on purpose — no chart
 * or timeline library is warranted for rendering fixture geometry.
 */
import { cx } from "../../../../shared/lib/cx";
import type { TimelineTrack } from "../../../../shared/types/film";

const TRACK_BLOCK: Record<TimelineTrack["kind"], string> = {
  video: "border-accent/40 bg-accent-soft text-accent",
  audio: "border-info/40 bg-info-soft text-info",
  music: "border-ok/40 bg-ok-soft text-ok",
  voice: "border-warn/40 bg-warn-soft text-warn",
  subtitle: "border-line-strong bg-surface-3 text-muted",
};

export function TimelineTracks({ tracks }: { tracks: TimelineTrack[] }) {
  const total = Math.max(
    1,
    ...tracks.flatMap((track) => track.clips.map((clip) => clip.startSec + clip.durationSec)),
  );

  return (
    <div className="flex flex-col gap-2">
      {tracks.map((track) => (
        <div key={track.id} className="flex items-center gap-3">
          <div className="w-28 shrink-0">
            <div className="truncate text-[11.5px] font-medium text-text">{track.label}</div>
            <div className="font-mono text-[9.5px] uppercase tracking-wider text-subtle">{track.kind}</div>
          </div>
          <div className="relative h-7 min-w-0 flex-1 overflow-hidden rounded border border-line bg-surface-2">
            {track.clips.map((clip) => (
              <div
                key={clip.id}
                title={`${clip.label} · ${clip.startSec.toFixed(1)}s–${(clip.startSec + clip.durationSec).toFixed(1)}s`}
                className={cx(
                  "absolute top-1 h-5 overflow-hidden rounded-sm border px-1",
                  TRACK_BLOCK[track.kind],
                )}
                style={{
                  left: `${(clip.startSec / total) * 100}%`,
                  width: `${(clip.durationSec / total) * 100}%`,
                }}
              >
                <span className="block truncate text-[9.5px] leading-5">{clip.label}</span>
              </div>
            ))}
          </div>
        </div>
      ))}
      <div className="flex items-center gap-3">
        <div className="w-28 shrink-0" />
        <div className="flex min-w-0 flex-1 justify-between font-mono text-[9.5px] text-subtle">
          <span>0s</span>
          <span>{total.toFixed(0)}s</span>
        </div>
      </div>
    </div>
  );
}
