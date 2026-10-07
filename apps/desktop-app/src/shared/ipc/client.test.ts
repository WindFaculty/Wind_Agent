import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { call, subscribe } from "./client";
import { emitMockEvent, registerMockHandler, resetMockHandlers, scenarioList, setMockScene } from "./mock";
import { setMockMode } from "./transport";
import { AppError } from "../types/common";

/**
 * Transport contract: a registered mock handler wins in mock mode; without one
 * the call falls through to Tauri; scenario switches map to typed errors.
 */
beforeEach(() => {
  resetMockHandlers();
  setMockMode(true);
  setMockScene({ mode: "live", latencyMs: 0 });
});

afterEach(() => {
  resetMockHandlers();
  vi.restoreAllMocks();
});

describe("call dispatch", () => {
  it("uses a registered mock handler in mock mode", async () => {
    registerMockHandler("app_status", async () => ({ ok: true }));
    await expect(call("app_status", undefined)).resolves.toEqual({ ok: true });
  });

  it("falls through to Tauri when no handler is registered", async () => {
    await expect(call("app_status", undefined)).rejects.toThrow(/Tauri bridge is missing/);
  });

  it("falls through to Tauri in real mode even with a handler", async () => {
    registerMockHandler("app_status", async () => ({ ok: true }));
    setMockMode(false);
    await expect(call("app_status", undefined)).rejects.toThrow(/Tauri bridge is missing/);
    setMockMode(true);
  });
});

describe("scenario switch", () => {
  it("maps offline to an OFFLINE AppError", async () => {
    registerMockHandler("app_status", async () => ({ ok: true }));
    setMockScene({ mode: "offline" });
    await expect(call("app_status", undefined)).rejects.toMatchObject({ code: "OFFLINE" });
  });

  it("keeps the error retryable for offline and non-retryable for permission", async () => {
    registerMockHandler("app_status", async () => ({ ok: true }));
    setMockScene({ mode: "offline" });
    await expect(call("app_status", undefined)).rejects.toMatchObject({ retryable: true });
    setMockScene({ mode: "permission_required" });
    await expect(call("app_status", undefined)).rejects.toMatchObject({ retryable: false });
  });

  it("trims fixtures in empty and partial scenes", () => {
    setMockScene({ mode: "empty" });
    expect(scenarioList([1, 2, 3])).toEqual([]);
    setMockScene({ mode: "partial" });
    expect(scenarioList([1, 2, 3, 4, 5, 6])).toEqual([1, 2]);
    setMockScene({ mode: "live" });
    expect(scenarioList([1, 2, 3])).toEqual([1, 2, 3]);
  });

  it("falls through to Tauri when no handler is registered (by design)", async () => {
    await expect(call("agent_sessions_list", undefined)).rejects.toThrow(/Tauri bridge is missing/);
  });

  it("invokeMock alone reports a missing handler as UNAVAILABLE", async () => {
    const { invokeMock } = await import("./mock");
    await expect(invokeMock("agent_sessions_list", undefined)).rejects.toMatchObject({ code: "UNAVAILABLE" });
  });
});

describe("events", () => {
  it("delivers mock events by name and unsubscribes", () => {
    const handler = vi.fn();
    const off = subscribe("app.host.health", handler);
    emitMockEvent("app.host.health", { status: "online", pipe: "p", at: 1 });
    expect(handler).toHaveBeenCalledTimes(1);
    expect(handler.mock.calls[0]?.[0]).toMatchObject({ name: "app.host.health", seq: 1 });
    off();
    emitMockEvent("app.host.health", { status: "offline", pipe: "p", at: 2 });
    expect(handler).toHaveBeenCalledTimes(1);
  });

  it("AppError carries code and hint", () => {
    const error = new AppError({ code: "UNAVAILABLE", message: "nope", hint: "later", retryable: false });
    expect(error.code).toBe("UNAVAILABLE");
    expect(error.message).toBe("nope");
  });
});
