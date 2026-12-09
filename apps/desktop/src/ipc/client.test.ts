import { resolve } from "node:path";
import { expect, mock, test } from "bun:test";
import type { ClientMethod } from "../generated/protocol";
import type { MethodTypes } from "./client";

type InvokeHandler = (command: string, args: Record<string, unknown>) => Promise<unknown>;

let handler: InvokeHandler = async () => {
  throw new Error("unexpected invoke");
};
const invocations: { command: string; args: Record<string, unknown> }[] = [];
const invoke = mock(async (command: string, args: Record<string, unknown>) => {
  invocations.push({ command, args });
  return handler(command, args);
});

class FakeChannel {
  onmessage?: (message: unknown) => void;
}

mock.module("@tauri-apps/api/core", () => ({ invoke, Channel: FakeChannel }));

const { call, subscribe, RpcCallError } = await import("./client");

test("call forwards the method and validated params through rpc_call", async () => {
  handler = async () => ({
    recovery: { phase: "idle", done: 0, total: 0 },
    index: { state: "unknown", progress: 0 },
    version: "0.1.0",
    profile: "dev",
  });

  const result = await call("host/status", {});
  expect(result.version).toBe("0.1.0");
  expect(invocations[0]).toEqual({
    command: "rpc_call",
    args: { method: "host/status", params: {} },
  });
});

test("bridge errors become RpcCallError with the protocol code", async () => {
  handler = async () => {
    throw {
      code: -32002,
      message: "Phương thức chưa được thương lượng trong initialize.",
      data: { code: "capability_not_negotiated" },
    };
  };

  try {
    await call("workspace/list", {});
    throw new Error("expected call to fail");
  } catch (error) {
    expect(error).toBeInstanceOf(RpcCallError);
    const rpcError = error as { code: number; data?: { code: string } };
    expect(rpcError.code).toBe(-32002);
    expect(rpcError.data?.code).toBe("capability_not_negotiated");
  }
});

test("subscribe routes channel messages and stops on unsubscribe", async () => {
  handler = async () => undefined;
  const received: unknown[] = [];
  const unsubscribe = subscribe((update) => received.push(update));

  const invocation = invocations.find((item) => item.command === "subscribe_updates");
  const channel = invocation?.args.channel as FakeChannel;
  expect(channel).toBeInstanceOf(FakeChannel);

  channel.onmessage?.({
    method: "host/update",
    params: { seq: 1, update: { type: "catalog_changed" } },
  });
  expect(received).toHaveLength(1);

  unsubscribe();
  channel.onmessage?.({
    method: "host/update",
    params: { seq: 2, update: { type: "catalog_changed" } },
  });
  expect(received).toHaveLength(1);
});

type BridgeOwnedMethod = "initialize" | "shutdown";
type ExposedClientMethod = Exclude<ClientMethod, BridgeOwnedMethod>;
type AssertEqual<A, B> = [A] extends [B] ? ([B] extends [A] ? true : false) : false;

test("MethodTypes covers every exposed generated ClientMethod and no extra methods", async () => {
  // Compile-time check: fails `tsc --noEmit` if any exposed ClientMethod is
  // missing from MethodTypes or if MethodTypes includes a removed/bridge-owned method.
  const exactTypeCoverage: AssertEqual<keyof MethodTypes, ExposedClientMethod> = true;
  expect(exactTypeCoverage).toBe(true);

  // Runtime check against the generated protocol schema's ClientMethod enum.
  const schemaPath = resolve(
    import.meta.dir,
    "../../../../crates/protocol/schema/protocol.v3.schema.json",
  );
  const schema = (await Bun.file(schemaPath).json()) as {
    $defs: { ClientMethod: { enum: string[] } };
  };
  const bridgeOwned = new Set<string>(["initialize", "shutdown"]);
  const expected = schema.$defs.ClientMethod.enum
    .filter((method) => !bridgeOwned.has(method))
    .sort();

  const clientSource = await Bun.file(resolve(import.meta.dir, "./client.ts")).text();
  const blockMatch = clientSource.match(/export interface MethodTypes \{([\s\S]*?)\n\}/);
  expect(blockMatch).not.toBeNull();
  const actual = [
    ...(blockMatch?.[1] ?? "").matchAll(/^\s{2}(?:"([^"]+)"|([a-zA-Z_]\w*)):\s*\{/gm),
  ]
    .map((match) => match[1] ?? match[2] ?? "")
    .sort();

  expect(actual).toEqual(expected);
});
