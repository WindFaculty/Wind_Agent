import { useState, type FormEvent } from "react";
import { useClient, type AuthKind, type Protocol, type Provider } from "@/shared/api";
import { useAction } from "@/shared/lib/useAction";
import { Button } from "@/shared/ui/Button";
import { Dialog } from "@/shared/ui/Dialog";
import { Field, SelectField } from "@/shared/ui/Field";
import { providerId } from "./provider-id";
import { useCredential } from "./useCredential";

const PROTOCOLS: Record<Protocol, string> = {
  openai_chat: "OpenAI Chat Completions",
  openai_responses: "OpenAI Responses",
  anthropic_messages: "Anthropic Messages",
  gemini_generate_content: "Gemini",
  gemini_live: "Gemini Live",
  gemini_decisions: "Gemini, chỉ phân loại",
  ollama: "Ollama",
};
const OFFERED = ["openai_chat", "openai_responses", "anthropic_messages", "gemini_generate_content", "ollama"] as const;
/** An account belongs to a provider that comes with the app, so it is not offered here. */
type KeyAuth = Exclude<AuthKind, "account">;
const AUTHS: Record<KeyAuth, string> = {
  bearer: "Authorization: Bearer",
  x_api_key: "x-api-key",
  x_goog_api_key: "x-goog-api-key",
  none: "Không cần khóa",
};
const entries = <K extends string>(names: Record<K, string>, keys = Object.keys(names) as K[]) =>
  keys.map((key) => [key, names[key]] as const);

function Credential({ provider }: { provider: Provider }) {
  const { busy, problem, words, ask, forget } = useCredential(provider);
  if (provider.auth === "none") return <p>Provider này không cần khóa.</p>;
  return (
    <>
      <p>
        {provider.credential_saved ? words.saved : words.missing}{" "}
        <button type="button" data-link disabled={busy} onClick={ask}>
          {busy ? words.waiting : provider.credential_saved ? words.again : words.ask}
        </button>{" "}
        {provider.credential_saved && (
          <button type="button" data-link disabled={busy} onClick={forget}>
            {words.forget}
          </button>
        )}
      </p>
      {problem && <p role="alert">{problem}</p>}
    </>
  );
}

/** Adds a provider, or shows one. Those that come with the app keep their address. */
export function ProviderDialog({ provider, onClose }: { provider: Provider | undefined; onClose(): void }) {
  const client = useClient();
  const { busy, problem, act } = useAction();
  const [removing, setRemoving] = useState(false);
  const [fields, setFields] = useState({
    name: provider?.name ?? "",
    base_url: provider?.base_url ?? "",
    protocol: provider?.protocol ?? ("openai_chat" as Protocol),
    auth: (provider?.auth ?? "bearer") as KeyAuth,
  });
  const set = (part: Partial<typeof fields>) => setFields((old) => ({ ...old, ...part }));

  if (provider?.builtin)
    return (
      <Dialog title={provider.name} onClose={onClose}>
        <form method="dialog" onSubmit={onClose}>
          <p>Có sẵn trong ứng dụng, gọi tới {provider.base_url}.</p>
          <Credential provider={provider} />
          <div>
            <Button type="submit">Đóng</Button>
          </div>
        </form>
      </Dialog>
    );

  const id = provider?.provider_id ?? providerId(fields.name);
  const save = async (event: FormEvent) => {
    event.preventDefault();
    const saved = await act(async () => {
      if (!id) throw new Error("Tên cần có ít nhất một chữ cái hoặc chữ số.");
      if (!provider && (await client.provider.list()).items.some((other) => other.provider_id === id))
        throw new Error("Đã có provider mang tên này.");
      await client.provider.upsert({
        ...fields,
        provider_id: id,
        ...(provider && {
          expected_revision: provider.revision,
          protocols: provider.protocols.filter((protocol) => protocol !== provider.protocol),
        }),
      });
    });
    if (saved) onClose();
  };
  const remove = async () => {
    if (!provider) return;
    if (await act(() => client.provider.remove({ provider_id: provider.provider_id, expected_revision: provider.revision })))
      onClose();
  };

  return (
    <Dialog title={provider?.name ?? "Thêm provider"} onClose={onClose}>
      <form onSubmit={(event) => void save(event)}>
        <Field label="Tên">
          <input required value={fields.name} onChange={(event) => set({ name: event.target.value })} />
        </Field>
        <Field label="Địa chỉ API">
          <input
            required
            type="url"
            placeholder="https://"
            value={fields.base_url}
            onChange={(event) => set({ base_url: event.target.value })}
          />
        </Field>
        <SelectField
          label="Giao thức"
          value={fields.protocol}
          options={entries(PROTOCOLS, [...new Set<Protocol>([...OFFERED, fields.protocol])])}
          onChange={(protocol) => set({ protocol: protocol as Protocol })}
        />
        <SelectField
          label="Gửi khóa bằng"
          value={fields.auth}
          options={entries(AUTHS)}
          onChange={(auth) => set({ auth: auth as KeyAuth })}
        />
        {provider ? <Credential provider={provider} /> : <p>Nhập khóa sau khi thêm, ngay trong danh sách provider.</p>}
        {problem && <p role="alert">{problem}</p>}
        {removing ? (
          <>
            <p>Xóa {provider?.name} cùng mọi model của nó khỏi gateway?</p>
            <div>
              <Button onClick={() => setRemoving(false)}>Giữ lại</Button>
              <Button tone="danger" disabled={busy} onClick={() => void remove()}>
                Xóa provider
              </Button>
            </div>
          </>
        ) : (
          <div>
            {provider && (
              <Button tone="danger" onClick={() => setRemoving(true)}>
                Xóa provider
              </Button>
            )}
            <Button onClick={onClose}>Hủy</Button>
            <Button type="submit" tone="primary" disabled={busy}>
              {provider ? "Lưu" : "Thêm provider"}
            </Button>
          </div>
        )}
      </form>
    </Dialog>
  );
}
