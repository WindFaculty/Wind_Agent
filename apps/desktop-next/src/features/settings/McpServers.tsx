import { useState, type FormEvent } from "react";
import { useMcpServers } from "@/entities/extension";
import { useClient, type McpServer, type McpServerState } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import { Field } from "@/shared/ui/Field";
import { State, type Tone } from "@/shared/ui/State";
import { Switch } from "@/shared/ui/Switch";
import { isJson, toInput } from "./mcp";
import css from "./Settings.module.css";

const STATES: Record<McpServerState, readonly [string, Tone]> = {
  ready: ["Đang chạy", "done"],
  starting: ["Đang mở", "run"],
  // Started by the first call to one of its tools.
  stopped: ["Mở khi agent cần", "idle"],
  failed: ["Có lỗi", "stop"],
  needs_auth: ["Cần đăng nhập", "need"],
  disabled: ["Đang tắt", "idle"],
};
const EXAMPLE = `{ "mcpServers": { "ten": { "command": "npx", "args": ["-y", "goi-mcp"] } } }`;

function ServerRow({ server }: { server: McpServer }) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const [removing, setRemoving] = useState(false);
  const { server_id, state, enabled, error, tool_count, ask_tools, transport, revision } = server;
  const [words, tone] = STATES[state];
  const run = (command: "login" | "logout" | "restart") => void act(() => client.mcp[command]({ server_id }));
  return (
    <li>
      <div>
        <b>{server_id}</b> <State tone={tone}>{words}</State>
        <p title={transport.type === "http" ? transport.url : [transport.command, ...transport.args].join(" ")}>
          {transport.type === "http" ? transport.url : [transport.command, ...transport.args].join(" ")}
        </p>
        {state === "ready" && (
          <p>
            {tool_count} công cụ{ask_tools > 0 && `, ${ask_tools} công cụ phải hỏi trước khi dùng`}
          </p>
        )}
        {(problem ?? error) && <p role="alert">{problem ?? error}</p>}
        <div className={css.links}>
          {removing ? (
            <>
              <span>Xóa {server_id}?</span>
              <button type="button" data-link disabled={busy} onClick={() => void act(() => client.mcp.remove({ server_id }))}>
                Xóa server
              </button>
              <button type="button" data-link onClick={() => setRemoving(false)}>
                Giữ lại
              </button>
            </>
          ) : (
            <>
              {state === "needs_auth" && (
                <button type="button" data-link disabled={busy} onClick={() => run("login")}>
                  Đăng nhập
                </button>
              )}
              {enabled && state !== "needs_auth" && (
                <button type="button" data-link disabled={busy} onClick={() => run("restart")}>
                  {state === "stopped" ? "Mở thử" : "Mở lại"}
                </button>
              )}
              {transport.type === "http" && state === "ready" && (
                <button type="button" data-link disabled={busy} onClick={() => run("logout")}>
                  Đăng xuất
                </button>
              )}
              <button type="button" data-link onClick={() => setRemoving(true)}>
                Xóa
              </button>
            </>
          )}
        </div>
      </div>
      <Switch
        label={`${enabled ? "Tắt" : "Bật"} ${server_id}`}
        on={enabled}
        disabled={busy}
        onChange={(on) =>
          void act(() => client.mcp.upsert({ server: toInput(server, on), expected_revision: revision }))
        }
      />
    </li>
  );
}

/** Takes the text that the documentation of a server gives. */
function Add() {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const [config, setConfig] = useState("");
  const add = async (event: FormEvent) => {
    event.preventDefault();
    const added = await act(async () => {
      if (!isJson(config)) throw new Error("Đoạn này chưa phải JSON đúng. Kiểm tra dấu ngoặc và dấu phẩy.");
      await client.mcp.import({ config_json: config });
    });
    if (added) setConfig("");
  };
  return (
    <section>
      <h3>Thêm server</h3>
      <form onSubmit={(event) => void add(event)}>
        <Field label="Dán cấu hình JSON trong tài liệu của server">
          <textarea
            required
            rows={5}
            spellCheck={false}
            placeholder={EXAMPLE}
            value={config}
            onChange={(event) => setConfig(event.target.value)}
          />
        </Field>
        <p>Server chạy lệnh trên máy bạn, chỉ bật server bạn tin. Server mới thêm ở trạng thái tắt. Khóa trong cấu hình được cất riêng, không hiện lại.</p>
        {problem && <p role="alert">{problem}</p>}
        <div className={css.actions}>
          <Button type="submit" tone="primary" disabled={busy || config.trim() === ""}>
            Thêm server
          </Button>
        </div>
      </form>
    </section>
  );
}

function List() {
  const state = useMcpServers();
  if (state.status === "loading") return <p>Đang đọc danh sách server.</p>;
  if (state.status === "error")
    return (
      <p role="alert">
        Không đọc được danh sách server: {state.error.message} <Button onClick={state.retry}>Thử lại</Button>
      </p>
    );
  if (state.data.length === 0) return <p>Chưa có server nào.</p>;
  return (
    <ul className={css.list}>
      {state.data.map((server) => (
        <ServerRow key={server.server_id} server={server} />
      ))}
    </ul>
  );
}

export function McpServers() {
  const client = useClient();
  if (!client.supports("mcp.list")) return <p>Host này chưa có MCP.</p>;
  return (
    <>
      <section>
        <h3>Server MCP</h3>
        <List />
      </section>
      <Add />
    </>
  );
}
