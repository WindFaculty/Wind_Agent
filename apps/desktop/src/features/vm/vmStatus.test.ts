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
  it("mặc định chạy trên host nhưng root trong máy ảo bật sẵn và RAM tối đa tự động", () => {
    expect(defaultVmSessionChoice.execution).toBe("host");
    expect(defaultVmSessionChoice.rootWorkload).toBe(true);
    expect(defaultVmSessionChoice.ramMaxMib).toBe(0);
  });
});
