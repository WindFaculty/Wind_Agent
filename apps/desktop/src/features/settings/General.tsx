import { useEffect, useState } from "react";
import { useMicrophone } from "@/entities/call";
import { PERMISSIONS } from "@/entities/session";
import { machineApps, useSetting } from "@/entities/setting";
import type { NotificationSetting, Permission } from "@/shared/api";
import { SelectField } from "@/shared/ui/Field";
import { Line } from "./Line";
import css from "./Settings.module.css";

const VOICES: readonly (readonly [string, string])[] = [
  ["Kore", "Kore, rõ ràng"],
  ["Fola", "Fola, tự nhiên"],
  ["Puck", "Puck, năng động"],
];
const NOTICES: readonly (readonly [keyof NotificationSetting, string])[] = [
  ["needs_decision", "Báo khi có việc cần bạn quyết định"],
  ["failed", "Báo khi một việc gặp lỗi"],
  ["done", "Báo khi một việc dài làm xong"],
];
const PREFERRED = "";
const WORKERS = [1, 2, 3, 4, 6, 8];

/** The names stay hidden until the user has let the app use a microphone once. */
function useMicrophones(): (readonly [string, string])[] {
  const [found, setFound] = useState<(readonly [string, string])[]>([]);
  useEffect(() => {
    const look = () =>
      void navigator.mediaDevices?.enumerateDevices().then(
        (devices) =>
          setFound(
            devices
              // Windows lists its preferred device a second time under these names.
              .filter(({ kind, deviceId }) => kind === "audioinput" && !["", "default", "communications"].includes(deviceId))
              .map(({ deviceId, label }, index) => [deviceId, label || `Micro ${index + 1}`] as const),
          ),
        () => {},
      );
    look();
    navigator.mediaDevices?.addEventListener("devicechange", look);
    return () => navigator.mediaDevices?.removeEventListener("devicechange", look);
  }, []);
  return found;
}

export function General() {
  const { setting, problem, save } = useSetting();
  const microphones = useMicrophones();
  const { deviceId, pick } = useMicrophone();
  if (!setting) return problem ? <p role="alert">Không đọc được cài đặt: {problem}</p> : <p>Đang đọc cài đặt.</p>;
  const { voice, agent, notification, orchestration, vm } = setting;
  const missing = deviceId !== undefined && !microphones.some(([id]) => id === deviceId);
  return (
    <>
      <section>
        <h3>Giọng nói</h3>
        <div className={css.pair}>
          <SelectField
            label="Micro"
            value={deviceId ?? PREFERRED}
            options={[
              [PREFERRED, "Micro mặc định"],
              ...microphones,
              ...(missing ? [[deviceId, "Micro đã chọn, đang không cắm"] as const] : []),
            ]}
            onChange={(id) => pick(id === PREFERRED ? undefined : id)}
          />
          <SelectField
            label="Giọng đọc"
            value={voice.voice}
            options={VOICES.some(([name]) => name === voice.voice) ? VOICES : [...VOICES, [voice.voice, voice.voice]]}
            onChange={(name) => void save((old) => ({ voice: { ...old.voice, voice: name } }))}
          />
        </div>
        <Line
          label="Đọc to câu trả lời"
          on={voice.read_aloud}
          onChange={(read_aloud) => void save((old) => ({ voice: { ...old.voice, read_aloud } }))}
        />
      </section>
      <section>
        <h3>Quyền mặc định</h3>
        <SelectField
          label="Khi nào agent phải hỏi bạn"
          value={agent.permission}
          options={PERMISSIONS}
          onChange={(permission) =>
            void save((old) => ({ agent: { ...old.agent, permission: permission as Permission } }))
          }
        />
        <p>Dùng cho hội thoại tạo từ bây giờ. Hội thoại đang có đổi ở khung Kế hoạch.</p>
      </section>
      <section>
        <h3>Worker</h3>
        <Line
          label="Cho agent chính chia việc lớn cho worker"
          on={orchestration.enabled}
          onChange={(enabled) => void save((old) => ({ orchestration: { ...old.orchestration, enabled } }))}
        />
        {orchestration.enabled && (
          <SelectField
            label="Số worker cùng lúc"
            value={String(orchestration.max_parallel_workers)}
            options={[...new Set([...WORKERS, orchestration.max_parallel_workers])]
              .sort((a, b) => a - b)
              .map((count) => [`${count}`, `${count}`] as const)}
            onChange={(count) =>
              void save((old) => ({ orchestration: { ...old.orchestration, max_parallel_workers: Number(count) } }))
            }
          />
        )}
        <p>Bật hoặc tắt chỉ áp dụng cho hội thoại tạo từ bây giờ.</p>
      </section>
      <section>
        <h3>Máy ảo</h3>
        <Line
          label="Cho agent dùng ứng dụng có cửa sổ trong máy ảo"
          on={vm.gui}
          onChange={(on) => void save(machineApps(on))}
        />
        <p>
          Áp dụng cho hội thoại tạo từ bây giờ. Lần đầu, máy ảo tự cài thêm phần này ở nền, mất vài phút và cần mạng.
          Trong lúc đó agent vẫn chạy lệnh được.
        </p>
      </section>
      <section>
        <h3>Thông báo</h3>
        {NOTICES.map(([key, label]) => (
          <Line
            key={key}
            label={label}
            on={notification[key]}
            onChange={(on) => void save((old) => ({ notification: { ...old.notification, [key]: on } }))}
          />
        ))}
      </section>
      {problem && <p role="alert">Chưa lưu được: {problem}</p>}
    </>
  );
}
