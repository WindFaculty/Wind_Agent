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

  test("11. Cài đặt có mục Skill và MCP, đổi công tắc rồi tải lại app vẫn mở được", () =>
    runCase("settings-skills-mcp-reload", async (page) => {
      const dialog: Query = { role: "dialog", name: "Cài đặt" };
      const tabs: Query = { role: "navigation", name: "Mục cài đặt", within: dialog };

      await page.step("Mở hộp thoại Cài đặt", async () => {
        await page.click({ role: "button", name: "Cài đặt" });
        await page.waitElement(dialog);
        const tabButtons = await page.queryAll({ role: "button", within: tabs });
        expect(tabButtons.map((tab) => tab.name)).toEqual(["Chung", "Skill", "MCP"]);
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
