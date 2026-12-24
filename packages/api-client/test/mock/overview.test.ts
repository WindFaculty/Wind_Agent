import { describe, expect, test } from "bun:test";

import type { Notification, Overview } from "../../src/generated/types";
import { connect } from "./harness";

async function watched(scenario: "approval" | "provider_error" | "chat") {
  const host = await connect({ scenario });
  const session = host.newSession("Thử");
  const overview = host.send("overview.get", {});
  const notifications = host.send("notification.list", {});
  host.send("event.subscribe", {
    topics: [
      { topic: "overview", since: overview.watermark },
      { topic: "notification", since: notifications.watermark },
    ],
  });
  const overviews = () =>
    host.events.filter((event) => event.topic === "overview").map((event) => event.data as Overview);
  const noticed = (type: string) =>
    host.events.filter((event) => event.type === type).map((event) => event.data as Notification);
  return { host, session, overview: overview.overview, notifications, overviews, noticed };
}

describe("overview and notifications", () => {
  test("follow a turn that asks for approval", async () => {
    const run = await watched("approval");
    const { host, session } = run;
    // A background run and a worker of the sample plan are waiting already.
    expect(run.overview).toMatchObject({
      running_sessions: [],
      pending_approvals: 2,
      unread_notifications: 2,
    });
    host.startTurn(session);
    host.advance(10_000);
    expect(run.overviews().at(-1)).toMatchObject({
      running_sessions: [session],
      pending_approvals: 3,
      unread_notifications: 3,
    });
    const added = run.noticed("notification.added");
    expect(added).toHaveLength(1);
    expect(added[0]).toMatchObject({ level: "action_needed", resolved: false });
    const target = added[0]?.target;
    if (target?.type !== "approval") throw new Error("expected an approval target");
    expect(target.session_id).toBe(session);

    host.send("approval.decide", { approval_id: target.approval_id, decision: "allow" });
    host.advance(60_000);
    expect(run.noticed("notification.updated").at(-1)).toMatchObject({ resolved: true });
    const last = run.overviews().at(-1) as Overview;
    expect(last.running_sessions).toEqual([]);
    expect(last.pending_approvals).toBe(2);
    expect(last.tokens_today).toBeGreaterThan(run.overview.tokens_today);
    expect(host.send("overview.get", {}).overview).toEqual(last);
  });

  test("a failed turn makes a notification and marks the provider", async () => {
    const run = await watched("provider_error");
    run.host.startTurn(run.session);
    run.host.advance(10_000);
    expect(run.noticed("notification.added")[0]).toMatchObject({
      level: "error",
      target: { type: "session", session_id: run.session },
    });
    const last = run.overviews().at(-1) as Overview;
    expect(last.providers_healthy).toBe(run.overview.providers_healthy - 1);
  });

  test("reading marks them once", async () => {
    const run = await watched("approval");
    const { host } = run;
    expect(host.send("notification.read", { notification_ids: ["ntf_none"] }).unread_count).toBe(2);
    expect(host.send("notification.read", {}).unread_count).toBe(0);
    expect(host.send("notification.read", {}).unread_count).toBe(0);
    expect(host.send("notification.list", { only_unread: true }).items).toEqual([]);
    expect(host.send("notification.list", {}).items[0]?.read).toBe(true);
    host.advance(5000);
    expect(run.noticed("notification.updated")).toHaveLength(2);
    expect(run.overviews().at(-1)?.unread_notifications).toBe(0);
  });

  test("the overview is sent at most once a second", async () => {
    const run = await watched("chat");
    run.host.startTurn(run.session);
    run.host.advance(500);
    expect(run.overviews().length).toBeLessThanOrEqual(1);
  });
});

describe("sample data", () => {
  test("starts with the conversation of the design", async () => {
    const host = await connect();
    const list = host.send("session.list", { workspace_id: "ws_mock" });
    const newest = list.items[0];
    expect(newest?.title).toBe("Làm lại giao diện");
    const { items, turns } = host.send("session.get", { session_id: newest?.session_id ?? "" });
    expect(turns).toHaveLength(2);
    expect(items.filter((item) => item.body.type === "tool_call")).toHaveLength(9);
    expect(items[0]?.body).toMatchObject({ type: "user_message", spoken: true });
  });
});

describe("provider health", () => {
  test("a provider that needs a key and has none is not counted healthy", async () => {
    const host = await connect({ scenario: "chat" });
    const added = host.send("provider.upsert", {
      provider_id: "needs-key",
      name: "Cần khóa",
      protocol: "openai_chat",
      base_url: "http://127.0.0.1:1/v1",
      auth: "bearer",
    });
    expect(added).toMatchObject({ credential_saved: false });
    const listed = host.send("provider.list", {});
    const enabled = listed.items.filter((provider) => provider.enabled);
    const healthy = enabled.filter((provider) => {
      const hasKey = provider.auth === "none" || provider.credential_saved;
      return (
        hasKey &&
        provider.health.state !== "open" &&
        provider.health.state !== "degraded"
      );
    });
    expect(healthy.length).toBeLessThan(enabled.length);
    const overview = host.send("overview.get", {}).overview;
    expect(overview.providers_enabled).toBe(enabled.length);
    expect(overview.providers_healthy).toBe(healthy.length);
  });
});
