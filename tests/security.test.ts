import { expect, test } from "bun:test";

const desktop = new URL("../apps/desktop/src-tauri/", import.meta.url);

test("both profiles enforce least-privilege capabilities, strict CSP, and isolation", async () => {
  const config = await Bun.file(new URL("tauri.conf.json", desktop)).json();
  const dev = await Bun.file(new URL("tauri.dev.conf.json", desktop)).json();
  const capability = await Bun.file(new URL("capabilities/main-health.json", desktop)).json();

  expect(config.app.withGlobalTauri).toBe(false);
  expect(config.app.windows[0].devtools).toBe(false);
  expect(config.app.security.capabilities).toEqual(["main-health"]);
  expect(capability.local).toBe(true);
  expect(capability.remote).toBeUndefined();
  expect(capability.windows).toEqual(["main"]);
  expect(capability.permissions).toEqual([
    "allow-get-app-info",
    "allow-health-check",
    "allow-start-task",
    "allow-cancel-task",
    "allow-submit-approval",
    "allow-rpc-call",
    "allow-subscribe-updates",
    "allow-pick-folder",
    "allow-api-open",
    "allow-api-send",
    "allow-api-close",
    "core:event:allow-listen",
    "core:event:allow-unlisten",
  ]);
  expect(capability.permissions).not.toContain("core:event:allow-emit");
  expect(capability.permissions.some((p: string) => p.includes("shell") || p.includes("fs"))).toBe(false);

  expect(config.app.security.csp).toContain("default-src 'none'");
  expect(config.app.security.csp).toContain("style-src 'self' 'unsafe-inline'");
  expect(config.app.security.csp).toContain("font-src 'self'");
  expect(config.app.security.csp).toContain("worker-src 'self'");
  expect(config.app.security.csp).not.toMatch(/script-src[^;]*unsafe-inline/);
  // Màn hình máy ảo (noVNC) chỉ được mở WebSocket loopback IPv4, không wildcard host.
  const directive = (csp: string, name: string) =>
    csp
      .split(";")
      .map((part: string) => part.trim())
      .find((part: string) => part.startsWith(`${name} `));
  const connectSrc = (csp: string) => directive(csp, "connect-src");
  expect(connectSrc(config.app.security.csp)).toBe(
    "connect-src ipc: http://ipc.localhost ws://127.0.0.1:*",
  );
  expect(config.app.security.csp).not.toMatch(/ws:\/\/\*/);
  // Trang HTML và ảnh của workspace mở trong khung riêng từ máy chủ xem trước; trang chính không tải gì từ đó.
  for (const csp of [config.app.security.csp, dev.app.security.devCsp]) {
    expect(directive(csp, "frame-src")).toBe("frame-src http://127.0.0.1:*");
    expect(directive(csp, "img-src")).toBe("img-src 'self' blob:");
  }
  expect(connectSrc(dev.app.security.devCsp)).toContain("ws://127.0.0.1:*");
  expect(dev.app.security.devCsp).toContain("ws://127.0.0.1:1420");
  expect(dev.build.devUrl).toBe("http://127.0.0.1:1420");
  expect(config.build.devUrl).toBeUndefined();
  expect(dev.identifier).toBe(`${config.identifier}.dev`);
});
