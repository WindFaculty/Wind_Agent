import { expect, test } from "bun:test";
import type { BlobReadParams, BlobReadResult } from "../../generated/protocol";
import { FRAME_MIN_INTERVAL_MS, FrameLoader, inferImageMime } from "./frameLoader";

const JPEG = new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00]);
const PNG = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00]);

function base64(bytes: Uint8Array): string {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}

function frameResult(bytes: Uint8Array): BlobReadResult {
  return { content: base64(bytes), total_len: bytes.length, encoding: "base64" };
}

async function flush(times = 4): Promise<void> {
  for (let index = 0; index < times; index += 1) await Promise.resolve();
}

test("a base64 frame becomes a blob object URL with the inferred image type", async () => {
  const created: { blob: Blob; url: string }[] = [];
  const refs: string[] = [];
  const urls: (string | null)[] = [];
  const loader = new FrameLoader({
    readBlob: async (params: BlobReadParams) => {
      refs.push(params.ref);
      expect(params.encoding).toBe("base64");
      return frameResult(JPEG);
    },
    onUrl: (url) => urls.push(url),
    createObjectUrl: (blob) => {
      const url = `blob:fake-${created.length + 1}`;
      created.push({ blob, url });
      return url;
    },
    revokeObjectUrl: () => {},
    minIntervalMs: 0,
  });

  loader.requestFrame("frame-1");
  await flush();

  expect(refs).toEqual(["frame-1"]);
  expect(created).toHaveLength(1);
  expect(created[0]?.blob.type).toBe("image/jpeg");
  expect(urls).toEqual(["blob:fake-1"]);
  expect(await created[0]?.blob.arrayBuffer().then((buffer) => new Uint8Array(buffer))).toEqual(JPEG);
  expect(inferImageMime(PNG)).toBe("image/png");
});

test("the previous frame URL is revoked when a new frame arrives and on dispose", async () => {
  const revoked: string[] = [];
  const loader = new FrameLoader({
    readBlob: async () => frameResult(JPEG),
    onUrl: () => {},
    createObjectUrl: (() => {
      let count = 0;
      return () => `blob:fake-${++count}`;
    })(),
    revokeObjectUrl: (url) => revoked.push(url),
    minIntervalMs: 0,
  });

  loader.requestFrame("frame-1");
  await flush();
  loader.requestFrame("frame-2");
  await flush();
  expect(revoked).toEqual(["blob:fake-1"]);

  loader.dispose();
  expect(revoked).toEqual(["blob:fake-1", "blob:fake-2"]);
});

test("at most one frame fetch is in flight; the newest ref waits", async () => {
  const resolvers: (() => void)[] = [];
  let active = 0;
  let maxActive = 0;
  const requested: string[] = [];
  const loader = new FrameLoader({
    readBlob: (params) => {
      requested.push(params.ref);
      active += 1;
      maxActive = Math.max(maxActive, active);
      return new Promise<BlobReadResult>((resolve) => {
        resolvers.push(() => {
          active -= 1;
          resolve(frameResult(JPEG));
        });
      });
    },
    onUrl: () => {},
    createObjectUrl: () => "blob:fake",
    revokeObjectUrl: () => {},
    minIntervalMs: 0,
  });

  loader.requestFrame("frame-1");
  loader.requestFrame("frame-2");
  await flush();
  expect(requested).toEqual(["frame-1"]);

  resolvers[0]?.();
  await flush();
  expect(requested).toEqual(["frame-1", "frame-2"]);
  expect(maxActive).toBe(1);
  resolvers[1]?.();
  await flush();
});

test("frames are rate capped to the configured interval", async () => {
  let now = 0;
  let scheduled: (() => void) | null = null;
  let scheduledDelay = 0;
  const requested: string[] = [];
  const loader = new FrameLoader({
    readBlob: async (params) => {
      requested.push(params.ref);
      return frameResult(JPEG);
    },
    onUrl: () => {},
    createObjectUrl: () => "blob:fake",
    revokeObjectUrl: () => {},
    now: () => now,
    schedule: (fn, delay) => {
      scheduled = fn;
      scheduledDelay = delay;
      return 0 as unknown as ReturnType<typeof setTimeout>;
    },
    cancelSchedule: () => {
      scheduled = null;
    },
  });

  loader.requestFrame("frame-1");
  await flush();
  expect(requested).toEqual(["frame-1"]);

  loader.requestFrame("frame-2");
  await flush();
  expect(requested).toEqual(["frame-1"]);
  expect(scheduled).not.toBeNull();
  expect(scheduledDelay).toBe(FRAME_MIN_INTERVAL_MS);

  now = FRAME_MIN_INTERVAL_MS;
  const runScheduled = scheduled as (() => void) | null;
  runScheduled?.();
  scheduled = null;
  await flush();
  expect(requested).toEqual(["frame-1", "frame-2"]);
});

test("clearing a frame revokes the URL and notifies null", async () => {
  const revoked: string[] = [];
  const urls: (string | null)[] = [];
  const loader = new FrameLoader({
    readBlob: async () => frameResult(JPEG),
    onUrl: (url) => urls.push(url),
    createObjectUrl: () => "blob:fake",
    revokeObjectUrl: (url) => revoked.push(url),
    minIntervalMs: 0,
  });

  loader.requestFrame("frame-1");
  await flush();
  loader.clearFrame();
  expect(urls).toEqual(["blob:fake", null]);
  expect(revoked).toEqual(["blob:fake"]);
});
