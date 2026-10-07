import { cx } from "../lib/cx";
import type { AssetType } from "../types/assets";
import { Icon, type IconName } from "./icons";

const TYPE_ICON: Record<AssetType, IconName> = {
  character: "user",
  prop: "package",
  environment: "layers",
  model3d: "cube",
  material: "sliders",
  texture: "grid",
  image: "image",
  video: "video",
  audio: "audio",
};

interface AssetThumbnailProps {
  type: AssetType;
  src?: string | null;
  name: string;
  size?: number;
  className?: string;
}

/** A fixed-size preview tile; falls back to the type glyph when no preview. */
export function AssetThumbnail({ type, src, name, size = 72, className }: AssetThumbnailProps) {
  return (
    <div
      className={cx(
        "flex shrink-0 items-center justify-center overflow-hidden rounded-md border border-line bg-surface-3",
        className,
      )}
      style={{ width: size, height: size }}
      title={name}
    >
      {src ? (
        <img src={src} alt={name} className="h-full w-full object-cover" loading="lazy" />
      ) : (
        <Icon name={TYPE_ICON[type]} size={Math.round(size / 3)} className="text-subtle" />
      )}
    </div>
  );
}

interface VideoPlayerProps {
  src: string | null;
  poster?: string | null;
  className?: string;
  label?: string;
}

/**
 * Native <video> for final outputs and shot previews. A missing source states
 * so instead of rendering a dead black box.
 */
export function VideoPlayer({ src, poster, className, label = "video" }: VideoPlayerProps) {
  if (!src) {
    return (
      <div
        className={cx(
          "flex aspect-video w-full flex-col items-center justify-center gap-2 rounded-lg border border-dashed border-line bg-surface-2 text-subtle",
          className,
        )}
      >
        <Icon name="video" size={26} />
        <span className="text-xs">No render available</span>
      </div>
    );
  }
  return (
    <video
      src={src}
      poster={poster ?? undefined}
      controls
      className={cx("aspect-video w-full rounded-lg border border-line bg-black", className)}
      aria-label={label}
    />
  );
}
