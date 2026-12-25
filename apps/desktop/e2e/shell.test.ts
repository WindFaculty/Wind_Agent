import { describe, expect, test } from "bun:test";
import { createSuite, type Query } from "./page";

const runCase = createSuite();
const RAIL: Query = { role: "navigation", name: "Trang" };
const EXPECTED_PAGES = ["Thư mục", "Agent", "Quản lý", "Máy ảo", "Gateway"];
const FORBIDDEN_PAGES = ["Git", "Review", "Trình duyệt", "Bản đồ mã"];

describe("Khung ứng dụng, Cài đặt và Trợ lý ảo", () => {
  test("1. Thanh bên có đúng năm trang và không có các lối vào cũ", () =>
    runCase("shell-five-pages", async (page) => {
      await page.step("Kiểm tra danh sách nút trong thanh bên", async () => {
        const buttons = await page.queryAll({ role: "button", within: RAIL });
        // Strip the pending-approval badge count appended to the Agent button.
        const names = buttons.map((button) => button.name.replace(/\s*\d+\+?$/, "").trim());
        expect(names).toEqual(EXPECTED_PAGES);
        for (const forbidden of FORBIDDEN_PAGES) {
          expect(names).not.toContain(forbidden);
        }
      });
    }));

  test("15. Chưa có dự án: Gateway vẫn dùng được, trang khác chỉ cách mở dự án", () =>
    runCase(
      "shell-no-project",
      async (page) => {
        await page.step("Trang Agent chỉ cách mở dự án", () => page.waitText("Chưa có dự án nào."));
        await page.step("Trang Gateway mở được tab Provider", async () => {
          await page.goPage("Gateway");
          const gateway: Query = { role: "region", name: "Gateway" };
          await page.click({ role: "button", name: "Provider", within: gateway });
          await page.waitElement({ role: "button", name: "Thêm provider", within: gateway });
        });
      },
      "/?kich-ban=empty",
    ));

  test("11. Cài đặt có đủ các mục, đổi công tắc rồi tải lại app vẫn mở được", () =>
    runCase("settings-skills-mcp-reload", async (page) => {
      const dialog: Query = { role: "dialog", name: "Cài đặt" };
      const tabs: Query = { role: "navigation", name: "Mục cài đặt", within: dialog };

      await page.step("Mở hộp thoại Cài đặt", async () => {
        await page.click({ role: "button", name: "Cài đặt" });
        await page.waitElement(dialog);
        const tabButtons = await page.queryAll({ role: "button", within: tabs });
        expect(tabButtons.map((tab) => tab.name)).toEqual(["Chung", "Skill", "MCP", "Hook", "Bộ nhớ", "Lịch chạy"]);
      });

      await page.step("Kiểm tra mục Skill", async () => {
        await page.click({ role: "button", name: "Skill", within: tabs });
        await page.waitText("Skill dùng được trong dự án này", dialog);
        await page.waitText("viet-tai-lieu", dialog);
      });

      await page.step("Kiểm tra mục MCP", async () => {
        await page.click({ role: "button", name: "MCP", within: tabs });
        await page.waitText("Server MCP", dialog);
        await page.waitText("context7", dialog);
      });

      await page.step("Đổi công tắc ứng dụng trong máy ảo", async () => {
        await page.click({ role: "button", name: "Chung", within: tabs });
        const toggle: Query = { role: "switch", name: "Cho agent dùng ứng dụng có cửa sổ trong máy ảo", within: dialog };
        const expected = (await page.waitElement(toggle)).checked === "true" ? "false" : "true";
        await page.click(toggle);
        await page.waitFor(async () => (await page.queryOne(toggle))?.checked === expected, `công tắc chuyển sang ${expected}`);
        expect(await page.queryOne({ role: "alert", within: dialog })).toBeNull();
      });

      await page.step("Đổi công tắc trong mục Chung rồi tải lại trang", async () => {
        await page.click({ role: "button", name: "Chung", within: tabs });
        const toggle: Query = { role: "switch", name: "Đọc to câu trả lời", within: dialog };
        const before = await page.waitElement(toggle);
        const expected = before.checked === "true" ? "false" : "true";
        await page.click(toggle);
        await page.waitFor(
          async () => ((await page.queryOne(toggle))?.checked === expected ? true : false),
          `công tắc chuyển sang ${expected}`,
        );
        await page.reload();
        const buttons = await page.queryAll({ role: "button", within: RAIL });
        expect(buttons).toHaveLength(5);
        expect(await page.queryOne({ role: "alert" })).toBeNull();
      });
    }));

  test("13. Tạo, sửa, tạm dừng, xóa lịch; thêm và xóa ghi nhớ; xem hook", () =>
    runCase("settings-schedule-memory-hook", async (page) => {
      const dialog: Query = { role: "dialog", name: "Cài đặt" };
      const tabs: Query = { role: "navigation", name: "Mục cài đặt", within: dialog };
      const button = (name: string): Query => ({ role: "button", name, within: dialog });
      const box = (name: string): Query => ({ role: "textbox", name, within: dialog });
      const schedule: Query = { role: "listitem", textContains: "Kiểm tra", within: dialog };

      await page.step("Tạo lịch chạy mỗi ngày", async () => {
        await page.click({ role: "button", name: "Cài đặt" });
        await page.click({ role: "button", name: "Lịch chạy", within: tabs });
        await page.click(button("Tạo lịch"));
        await page.fill(box("Tên lịch"), "Kiểm tra hằng ngày");
        await page.fill(box("Việc giao cho agent"), "Chạy test rồi báo kết quả.");
        await page.click(button("Tạo lịch"));
        await page.waitText("Mỗi ngày lúc 08:00", dialog);
      });

      await page.step("Sửa tên lịch", async () => {
        await page.click({ role: "button", name: "Sửa", within: schedule });
        await page.fill(box("Tên lịch"), "Kiểm tra buổi sáng");
        await page.click(button("Lưu lịch"));
        await page.waitText("Kiểm tra buổi sáng", schedule);
      });

      await page.step("Chạy ngay thì thấy kết quả và lối vào hội thoại", async () => {
        await page.click({ role: "button", name: "Chạy ngay", within: schedule });
        await page.waitElement({ role: "button", name: "Xem hội thoại", within: schedule });
        await page.waitText("Lần trước xong", schedule);
      });

      await page.step("Tạm dừng rồi xóa lịch", async () => {
        await page.click({ role: "switch", name: "Tạm dừng lịch Kiểm tra buổi sáng", within: dialog });
        await page.waitElement({ role: "switch", name: "Bật lịch Kiểm tra buổi sáng", within: dialog });
        await page.click({ role: "button", name: "Xóa", within: schedule });
        await page.click({ role: "button", name: "Xóa hẳn", within: schedule });
        await page.waitGone(schedule);
      });

      await page.step("Thêm rồi xóa một ghi nhớ", async () => {
        await page.click({ role: "button", name: "Bộ nhớ", within: tabs });
        await page.fill(box("Điều agent cần nhớ"), "Luôn chạy test bằng bun.");
        await page.click(button("Thêm ghi nhớ"));
        const row: Query = { role: "listitem", textContains: "Luôn chạy test bằng bun.", within: dialog };
        await page.waitElement(row);
        await page.click({ role: "button", name: "Xóa", within: row });
        await page.click({ role: "button", name: "Xóa hẳn", within: row });
        await page.waitGone(row);
      });

      await page.step("Mục Hook liệt kê hook đang có", async () => {
        await page.click({ role: "button", name: "Hook", within: tabs });
        await page.waitText("Trước khi agent dùng công cụ", dialog);
        expect(await page.queryOne({ role: "alert", within: dialog })).toBeNull();
      });
    }));

  test("12. Ngăn Trợ lý ảo mở từ bên phải và đóng bằng Esc", () =>
    runCase("assistant-drawer-esc", async (page) => {
      const trigger: Query = { role: "button", nameContains: "Trợ lý ảo" };
      const drawer: Query = { role: "region", name: "Trợ lý ảo" };

      await page.step("Mở ngăn Trợ lý ảo từ thanh trên", async () => {
        await page.click(trigger);
        const box = await page.waitElement(drawer);
        const viewportWidth = await page.eval<number>("window.innerWidth");
        expect(box.width).toBeGreaterThanOrEqual(200);
        expect(box.left).toBeGreaterThan(viewportWidth / 2);
        expect(box.right).toBeGreaterThanOrEqual(viewportWidth - 32);
        expect((await page.queryOne(trigger))?.expanded).toBe("true");
      });

      await page.step("Đóng ngăn Trợ lý ảo bằng phím Esc", async () => {
        await page.pressKey("Escape");
        await page.waitGone(drawer);
        expect((await page.queryOne(trigger))?.expanded).toBe("false");
      });
    }));
});
