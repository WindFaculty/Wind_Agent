import { MousePointer2, Pause, Play } from "lucide-react";
import { SHARED_ID } from "@/entities/machine";
import { useImage, type VmActivity, type VmActivityKind } from "@/shared/api";
import { formatTimeSeconds } from "@/shared/lib/format";
import { Button, IconButton } from "@/shared/ui/Button";
import { LiveScreen } from "./LiveScreen";
import css from "./MachineActivity.module.css";
import { frameAt, type useReplay } from "./useReplay";

export type ScreenMode = "live" | "replay";

const ACTIONS: Partial<Record<VmActivityKind, string>> = {
  click: "Bấm",
  double_click: "Bấm đúp",
  right_click: "Bấm chuột phải",
  type_text: "Gõ chữ",
  press_key: "Nhấn phím",
  hotkey: "Phím tắt",
  scroll: "Cuộn",
  set_value: "Điền ô",
  launch_app: "Mở ứng dụng",
  focus_window: "Chuyển cửa sổ",
};

function Pointer({ entry }: { entry: VmActivity }) {
  const { x, y, screen_width: width, screen_height: height } = entry;
  if (x === undefined || y === undefined || !width || !height) return null;
  return (
    <span className={css.pointer} style={{ left: `${(x / width) * 100}%`, top: `${(y / height) * 100}%` }}>
      <MousePointer2 size={22} />
      {ACTIONS[entry.kind] && <b data-left={x > width * 0.75 || undefined} data-up={y > height * 0.85 || undefined}>{ACTIONS[entry.kind]}</b>}
    </span>
  );
}

/** The live view or the screen after each action, played back like a recording. */
export function Screen({
  machineId,
  sessionId,
  list,
  replay,
  mode,
  onReplay,
}: {
  machineId: string;
  /** Whose screen to show live, in the shared machine. */
  sessionId: string | undefined;
  list: VmActivity[];
  replay: ReturnType<typeof useReplay>;
  mode: ScreenMode;
  onReplay(): void;
}) {
  const frame = frameAt(list, replay.index, machineId === SHARED_ID);
  const image = useImage(mode === "replay" ? frame?.frame : undefined);
  const now = list[replay.index];
  return (
    <>
      <div className={css.stage}>
        {mode === "live" ? (
          <LiveScreen key={`${machineId}/${sessionId ?? ""}`} vmId={machineId} sessionId={sessionId} />
        ) : frame ? (
          <figure>
            {/* The picture keeps the shape of the screen, so the pointer lands where it acted. */}
            <div className={css.picture} style={{ aspectRatio: `${frame.screen_width ?? 16} / ${frame.screen_height ?? 9}` }}>
              {image && <img src={image} alt={`Màn hình: ${frame.summary}`} />}
              {image && <Pointer entry={frame} />}
            </div>
            <figcaption>
              Ảnh lúc {formatTimeSeconds(frame.at_ms)}. {frame.summary}
            </figcaption>
          </figure>
        ) : (
          <p>Chưa có thao tác nào trên màn hình. Các lệnh đã chạy nằm ở nhật ký bên dưới.</p>
        )}
      </div>
      <div className={css.player}>
        <IconButton
          label={replay.playing ? "Dừng phát lại" : "Phát lại"}
          disabled={list.length < 2}
          onClick={() => {
            onReplay();
            replay.toggle();
          }}
        >
          {replay.playing ? <Pause /> : <Play />}
        </IconButton>
        <input
          type="range"
          aria-label="Vị trí trong nhật ký"
          aria-valuetext={now && formatTimeSeconds(now.at_ms)}
          min={0}
          max={Math.max(list.length - 1, 0)}
          value={Math.max(replay.index, 0)}
          disabled={list.length < 2}
          onChange={(event) => {
            onReplay();
            replay.seek(Number(event.target.value));
          }}
        />
        <Button
          aria-pressed={mode === "replay" && replay.following}
          onClick={() => {
            onReplay();
            replay.follow();
          }}
        >
          Mới nhất
        </Button>
      </div>
    </>
  );
}
