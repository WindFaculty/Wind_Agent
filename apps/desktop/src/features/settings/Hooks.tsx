import { useState } from "react";
import { useHooks } from "@/entities/extension";
import { useClient, type Hook } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import { State } from "@/shared/ui/State";
import { Switch } from "@/shared/ui/Switch";
import css from "./Settings.module.css";

const EVENTS: Record<string, string> = {
  SessionStart: "Khi mở hội thoại",
  SessionEnd: "Khi đóng hội thoại",
  UserPromptSubmit: "Khi bạn gửi tin",
  PreToolUse: "Trước khi agent dùng công cụ",
  PostToolUse: "Sau khi agent dùng công cụ",
  Stop: "Khi agent trả lời xong",
};

function HookRow({ hook, workspaceId }: { hook: Hook; workspaceId: string }) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const [reading, setReading] = useState(false);
  const { hook_id, event, matcher, command, approved, approved_hash, hash, enabled, on_failure, scripts } = hook;
  const approve = async () => {
    // The hash is of what is on screen: the host refuses when the files changed since.
    if (await act(() => client.hook.approve({ hook_id, approved_hash: hash, workspace_id: workspaceId }))) setReading(false);
  };
  return (
    <li>
      <div>
        <b>
          {EVENTS[event] ?? event}
          {matcher !== undefined && `: ${matcher}`}
        </b>{" "}
        <small>{hook.source === "profile" ? "của bạn" : "của dự án này"}</small>
        <p title={command}>
          <code>{command}</code>
        </p>
        {on_failure === "block" && <p>Lệnh lỗi thì agent phải dừng bước đó.</p>}
        {!approved && (
          <State tone="need">{approved_hash === undefined ? "Chưa cho phép, nên chưa chạy" : "Đã đổi từ lần bạn cho phép"}</State>
        )}
        {hook.warnings.map((warning) => (
          <p key={warning}>{warning}</p>
        ))}
        {problem && <p role="alert">{problem}</p>}
        {reading ? (
          <>
            <pre className={css.code}>{command}</pre>
            {scripts.map((script) => (
              <div key={script.path}>
                <small>{script.path}</small>
                <pre className={css.code}>{script.content}</pre>
              </div>
            ))}
            <div className={css.actions}>
              <Button tone="primary" disabled={busy} onClick={() => void approve()}>
                Cho phép chạy
              </Button>
              <Button onClick={() => setReading(false)}>Đóng</Button>
            </div>
          </>
        ) : (
          !approved && (
            <div className={css.links}>
              <button type="button" data-link onClick={() => setReading(true)}>
                Xem lệnh để cho phép
              </button>
            </div>
          )
        )}
      </div>
      <Switch
        label={`${enabled ? "Tắt" : "Bật"} hook ${command}`}
        on={enabled}
        disabled={busy}
        onChange={(on) =>
          void act(() => client.hook.enabled.set({ hook_id, enabled: on, workspace_id: workspaceId }))
        }
      />
    </li>
  );
}

function List({ workspaceId }: { workspaceId: string }) {
  const state = useHooks(workspaceId);
  if (state.status === "loading") return <p>Đang đọc danh sách hook.</p>;
  if (state.status === "error")
    return (
      <p role="alert">
        Không đọc được danh sách hook: {state.error.message} <Button onClick={state.retry}>Thử lại</Button>
      </p>
    );
  const { hooks, warnings } = state.data;
  return (
    <>
      {warnings.map((warning) => (
        <p key={warning} role="alert">
          {warning}
        </p>
      ))}
      {hooks.length === 0 && <p>Dự án này chưa có hook nào.</p>}
      <ul className={css.list}>
        {hooks.map((hook) => (
          <HookRow key={hook.hook_id} hook={hook} workspaceId={workspaceId} />
        ))}
      </ul>
    </>
  );
}

export function Hooks({ workspaceId }: { workspaceId: string | undefined }) {
  const client = useClient();
  if (!client.supports("hook.list")) return <p>Host này chưa có hook.</p>;
  if (workspaceId === undefined) return <p>Mở một dự án để xem hook của dự án đó.</p>;
  return (
    <section>
      <h3>Lệnh tự chạy theo việc của agent</h3>
      <p>
        Hook của dự án khai báo trong <code>.claude/settings.json</code>, theo mẫu của Claude Code. Lệnh chạy trên máy
        bạn, nên hook của dự án chỉ chạy sau khi bạn xem và cho phép.
      </p>
      <List workspaceId={workspaceId} />
    </section>
  );
}
