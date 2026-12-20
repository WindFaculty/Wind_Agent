import { describe, expect, it } from "bun:test";
import { formatBytes } from "./useVmStatus";
import { defaultVmSessionChoice } from "./VmSessionFields";

describe("formatBytes", () => {
  it("định dạng các bậc dung lượng", () => {
    expect(formatBytes(undefined)).toBe("—");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(2048)).toBe("2.0 KiB");
    expect(formatBytes(5 * 1024 * 1024)).toBe("5.0 MiB");
    expect(formatBytes(8 * 1024 * 1024 * 1024)).toBe("8.0 GiB");
  });
});

describe("defaultVmSessionChoice", () => {
  it("mặc định chạy trong máy ảo với root bật sẵn và RAM tối đa tự động (Q-G7-09)", () => {
    expect(defaultVmSessionChoice.execution).toBe("vm");
    expect(defaultVmSessionChoice.rootWorkload).toBe(true);
    expect(defaultVmSessionChoice.ramMaxMib).toBe(0);
  });
});
