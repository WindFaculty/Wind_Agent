import { expect, test } from "bun:test";
import { liveOf, type LiveState } from "@/shared/api/live";
import { setup } from "@/shared/api/mock-session";
import { catalogLive, changeAuto, chatModels, modelOptions, providersInUse, trouble, unusable, type Catalog } from ".";

const data = (live: { store: { getState(): LiveState<Catalog> } }): Catalog => {
  const state = live.store.getState();
  if (state.status !== "ready") throw new Error(`live is ${state.status}`);
  return state.data;
};
const muse = { provider_id: "openrouter", model_id: "muse-ember-1.1" };

async function open() {
  const session = await setup("chat");
  const live = liveOf(session.client, catalogLive, null);
  live.retain();
  await session.run(300);
  return { ...session, live };
}

test("turning a provider off takes its models out of the choices and says why", async () => {
  const { client, live, run, settle } = await open();
  expect(chatModels(data(live)).some((model) => model.model_id === muse.model_id)).toBe(true);
  expect(unusable(data(live), muse)).toBeUndefined();
  await settle(client.provider.enabled.set({ provider_id: "openrouter", enabled: false }));
  await run(300);
  expect(chatModels(data(live)).some((model) => model.provider_id === "openrouter")).toBe(false);
  expect(unusable(data(live), muse)).toBe("OpenRouter đang tắt");
});

test("turning a model off, and removing its key, reach the list", async () => {
  const { client, live, run, settle } = await open();
  await settle(
    client.model.enabled.set({ provider_id: "openrouter", models: [{ model_id: muse.model_id, enabled: false }] }),
  );
  await settle(client.credential.delete({ provider_id: "anthropic" }));
  await run(300);
  expect(unusable(data(live), muse)).toBe("đang tắt");
  const anthropic = data(live).providers.find((provider) => provider.provider_id === "anthropic");
  expect(anthropic && trouble(anthropic)).toBe("Chưa có khóa API");
  expect(chatModels(data(live)).some((model) => model.tier === "voice")).toBe(false);
});

test("signing in to an account brings its models, signing out takes them away", async () => {
  const { client, live, run, settle } = await open();
  const codex = () => data(live).providers.find((provider) => provider.auth === "account")!;
  const models = () => data(live).models.filter((model) => model.provider_id === codex().provider_id).length;
  expect(trouble(codex())).toBe("Chưa đăng nhập");
  await settle(client.credential.prompt({ provider_id: codex().provider_id }));
  await run(300);
  expect(trouble(codex())).toBeUndefined();
  expect(models()).toBe(1);
  await settle(client.credential.delete({ provider_id: codex().provider_id }));
  await run(300);
  expect([codex().credential_saved, models()]).toEqual([false, 0]);
});

test("two quick changes to the auto model are both kept", async () => {
  const { client, live, settle } = await open();
  await settle(
    Promise.all([
      changeAuto(client, (auto) => ({ ...auto, mode: "rules" })),
      changeAuto(client, (auto) => ({ ...auto, enabled: false })),
    ]),
  );
  const saved = await settle(client.model.auto.get());
  expect(saved).toMatchObject({ mode: "rules", enabled: false, revision: 3 });
  expect(data(live).auto).toEqual(saved);
});

test("a refused change is taken back", async () => {
  const { client, live, settle } = await open();
  const old = data(live).auto;
  const refused = await settle(changeAuto(client, (auto) => ({ ...auto, deadline_ms: 0 })).then(() => false, () => true));
  expect(refused).toBe(true);
  expect(data(live).auto).toEqual(old);
});

test("the same model from two providers can be told apart", () => {
  const ref = (provider_id: string, model_id: string) => ({ provider_id, model_id });
  const options = modelOptions([ref("a", "glm"), ref("b", "glm"), ref("b", "gpt")], ref("a", "glm"), ({ model_id }) => model_id);
  expect(options.map(([, name]) => name)).toEqual(["glm (a)", "glm (b)", "gpt"]);
});

test("a provider without a key and without a model in use does not count", async () => {
  const { live } = await open();
  const known = data(live);
  const first = known.providers[0]!;
  const spare = { ...first, provider_id: "spare", enabled: true, credential_saved: false };
  const ids = (catalog: Catalog) => providersInUse(catalog).map((provider) => provider.provider_id);
  expect(ids({ ...known, providers: [spare] })).toEqual([]);
  expect(ids({ ...known, providers: [{ ...spare, credential_saved: true }] })).toEqual(["spare"]);
  const model = { ...known.models[0]!, provider_id: "spare", enabled: true };
  expect(ids({ ...known, providers: [spare], models: [model] })).toEqual(["spare"]);
});
