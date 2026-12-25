import { describe, expect, test } from "bun:test";
import { createSuite, type Query } from "./page";

const runCase = createSuite();
const TREE: Query = { role: "region", name: "Cây thư mục" };
const VIEWER: Query = { role: "region", name: "Khung xem" };
const MODE_GROUP: Query = { role: "group", name: "Cách mở file", within: VIEWER };
const NOTES: Query = { role: "complementary", name: "Ghi chú" };

describe("Trang Thư mục", () => {
  test("7. Mở tệp ở chế độ xem, sửa rồi lưu, tìm theo tên, chọn đoạn và tạo ghi chú", () =>
    runCase("files-view-edit-search-note", async (page) => {
      await page.step("Chuyển sang trang Thư mục và mở README.md ở chế độ xem", async () => {
        await page.goPage("Thư mục");
        await page.click({ role: "button", name: "README.md", within: TREE });
        await page.waitText("Ứng dụng lập trình đa model", VIEWER);
        expect((await page.queryOne({ role: "button", name: "Xem", within: MODE_GROUP }))?.pressed).toBe("true");
        expect(await page.queryOne({ role: "textbox", name: "Nội dung README.md", within: VIEWER })).toBeNull();
      });

      await page.step("Chuyển sang chế độ sửa, thêm chữ rồi lưu", async () => {
        await page.click({ role: "button", name: "Sửa", within: MODE_GROUP });
        const editor: Query = { role: "textbox", name: "Nội dung README.md", within: VIEWER };
        await page.waitElement(editor);
        await page.appendText(editor, "\nDòng kiểm thử E2E.\n");
        await page.waitText("Chưa lưu", VIEWER);
        await page.click({ role: "button", name: "Lưu", within: VIEWER });
        await page.waitText("Đã lưu", VIEWER);
        await page.click({ role: "button", name: "Xem", within: MODE_GROUP });
        await page.waitText("Dòng kiểm thử E2E.", VIEWER);
      });

      await page.step("Tìm tệp theo tên và mở Rail.tsx", async () => {
        await page.fill({ role: "searchbox", name: "Tìm file", within: TREE }, "Rail");
        await page.waitElement({ role: "heading", name: "Tên file", within: TREE });
        await page.click({ role: "button", nameContains: "Rail.tsx", within: TREE });
        await page.waitText("export function Rail()", VIEWER);
      });

      await page.step("Chọn đoạn trong tệp và tạo ghi chú", async () => {
        const bounds = await page.eval<{ left: number; right: number; y: number } | null>(
          `(() => {
            const root = findOne(${JSON.stringify(VIEWER)});
            if (!root) return null;
            const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
            for (let node = walker.nextNode(); node; node = walker.nextNode()) {
              if (!node.data.includes("export function Rail()")) continue;
              node.parentElement?.scrollIntoView({ block: "center" });
              const range = document.createRange();
              range.selectNodeContents(node);
              const rect = range.getBoundingClientRect();
              if (rect.width > 0 && rect.height > 0) {
                return { left: rect.left + 2, right: rect.right - 2, y: rect.top + rect.height / 2 };
              }
            }
            return null;
          })()`,
        );
        expect(bounds).not.toBeNull();
        if (!bounds) return;
        await page.session.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: bounds.left, y: bounds.y });
        await page.session.send("Input.dispatchMouseEvent", {
          type: "mousePressed",
          x: bounds.left,
          y: bounds.y,
          button: "left",
          clickCount: 1,
        });
        await page.session.send("Input.dispatchMouseEvent", {
          type: "mouseMoved",
          x: (bounds.left + bounds.right) / 2,
          y: bounds.y,
          button: "left",
          buttons: 1,
        });
        await page.session.send("Input.dispatchMouseEvent", {
          type: "mouseMoved",
          x: bounds.right,
          y: bounds.y,
          button: "left",
          buttons: 1,
        });
        await page.session.send("Input.dispatchMouseEvent", {
          type: "mouseReleased",
          x: bounds.right,
          y: bounds.y,
          button: "left",
          clickCount: 1,
        });

        // Distinguish the floating passage "Ghi chú" button from the top-bar icon toggle (which carries aria-pressed).
        const noteAction: Query = { role: "button", name: "Ghi chú", hasPressed: false, within: VIEWER };
        await page.click(noteAction);
        await page.waitElement(NOTES);
        await page.fill({ role: "textbox", name: "Ghi chú", within: NOTES }, "Kiểm tra lại danh sách năm trang");
        await page.click({ role: "button", name: "Lưu ghi chú", within: NOTES });
        await page.waitText("Kiểm tra lại danh sách năm trang", NOTES);
      });
    }));
});
