import { API_VERSION } from "../../generated/methods";
import { fail, invalid } from "../fail";
import type { Handlers } from "../server";
import { HOST_VERSION } from "../state";
import { MAX_FRAME_BYTES } from "../turns";

/** Largest piece `blob.read` returns when `max_bytes` is omitted. */
const BLOB_CHUNK = 65_536;

export const systemHandlers = {
  "system.handshake": (params, { host }) => {
    if (params.api_version !== API_VERSION) {
      fail("version_mismatch", `Host chỉ nói API phiên bản ${API_VERSION}.`);
    }
    return {
      api_version: API_VERSION,
      build_id: "mock",
      host_version: HOST_VERSION,
      methods: host.methods,
      max_frame_bytes: MAX_FRAME_BYTES,
      services: host.store.status().services,
    };
  },
  "system.health": () => ({}),
  "system.status": (_, { host }) => ({
    status: host.store.status(),
    watermark: host.bus.watermark("system"),
  }),
  "system.shutdown": (_, { host, after }) => {
    host.store.shuttingDown = true;
    host.bus.publish("system", { type: "status.changed", data: host.store.status() });
    after(() => host.clock.schedule(100, () => host.disconnect("Host đã tắt.")));
    return {};
  },
  "blob.read": ({ blob_id, offset = 0, max_bytes = BLOB_CHUNK }, { host }) => {
    const blob = host.store.blobs.get(blob_id);
    if (!blob) fail("not_found", "Không tìm thấy nội dung.");
    const total = blob.bytes.length;
    if (offset < 0 || offset > total) invalid("offset", "offset nằm ngoài nội dung.");
    if (max_bytes < 1) invalid("max_bytes", "max_bytes phải lớn hơn 0.");
    let end = Math.min(total, offset + max_bytes);
    if (!blob.binary) {
      // Text pieces end between characters.
      const inside = (at: number) => at < total && ((blob.bytes[at] as number) & 0xc0) === 0x80;
      while (end > offset && inside(end)) end--;
      if (end === offset && offset < total) {
        end = offset + 1;
        while (inside(end)) end++;
      }
    }
    const piece = blob.bytes.subarray(offset, end);
    return {
      encoding: blob.binary ? "base64" : "utf8",
      data: blob.binary
        ? btoa(Array.from(piece, (byte) => String.fromCharCode(byte)).join(""))
        : new TextDecoder().decode(piece),
      total_bytes: total,
      ...(end < total && { next_offset: end }),
      ...(blob.media_type !== undefined && { media_type: blob.media_type }),
    };
  },
} satisfies Handlers;
