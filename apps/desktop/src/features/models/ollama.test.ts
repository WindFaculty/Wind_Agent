import { expect, test } from "bun:test";
import type { GpuInfo } from "../../generated/protocol";
import {
  expiresText,
  formatMib,
  pullPercent,
  vramFit,
  vramUsedPercent,
  vramText,
} from "./ollama";

const gpu: GpuInfo = {
  name: "RTX 4070",
  vram_total_mib: 12_282,
  vram_used_mib: 5_120,
};

test("Ollama memory values format as MB/GB and the GPU bar stays bounded", () => {
  expect(formatMib(512)).toBe("512 MB");
  expect(formatMib(5_120)).toBe("5 GB");
  expect(formatMib(12_282)).toBe("12 GB");
  expect(formatMib(undefined)).toBe("không rõ");
  expect(vramText(gpu)).toBe("5 GB / 12 GB VRAM");
  expect(vramUsedPercent(gpu)).toBe(42);
  expect(vramUsedPercent({ ...gpu, vram_used_mib: 20_000 })).toBe(100);
  expect(vramUsedPercent(undefined)).toBeNull();
});

test("a model's VRAM fit accounts for total size and current headroom", () => {
  expect(vramFit({ vram_mib: 4_000 }, gpu)).toBe("fits");
  expect(vramFit({ vram_mib: 8_000 }, gpu)).toBe("tight");
  expect(vramFit({ vram_mib: 13_000 }, gpu)).toBe("too_large");
  expect(vramFit({ vram_mib: 4_000 }, undefined)).toBe("unknown");
  expect(vramFit({}, gpu)).toBe("unknown");
});

test("pull progress is a clamped percentage", () => {
  expect(pullPercent({ model: "m", completed: 40, total: 100, status: "downloading" })).toBe(40);
  expect(pullPercent({ model: "m", completed: 120, total: 100, status: "done" })).toBe(100);
  expect(pullPercent({ model: "m", completed: 0, total: 0, status: "start" })).toBeNull();
  expect(pullPercent(undefined)).toBeNull();
});

test("loaded models show the remaining keep-alive time", () => {
  const now = 1_000_000;
  expect(expiresText({ model: "m", size_vram_mib: 1, until_ms: now + 90_000 }, now)).toBe(
    "hết hạn sau 2 phút",
  );
  expect(expiresText({ model: "m", size_vram_mib: 1, until_ms: now - 1 }, now)).toBe(
    "đã hết hạn",
  );
  expect(expiresText({ model: "m", size_vram_mib: 1 }, now)).toBeNull();
});
