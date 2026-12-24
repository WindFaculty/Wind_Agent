import { describe, expect, test } from "bun:test";
import { createSuite, type Query } from "./page";

const runCase = createSuite();
const PLAN: Query = { role: "region", name: "Kế hoạch" };
const WORKER: Query = { role: "region", name: "Worker" };

describe("Trang Quản lý", () => {
  test("8. Có các bước kèm giờ bắt đầu, bấm worker thấy chi tiết, tạm dừng rồi tiếp tục", () =>
    runCase("manage-steps-worker-pause-resume", async (page) => {
      await page.step("Mở trang Quản lý và kiểm tra các bước kèm giờ bắt đầu", async () => {
        await page.goPage("Quản lý");
        await page.waitElement(PLAN);
        const headings = await page.queryAll({ role: "heading", within: PLAN });
        const stepHeadings = headings.map((item) => item.text).filter((text) => text.startsWith("Bước "));
        expect(stepHeadings.length).toBeGreaterThanOrEqual(4);
        const withStartTime = stepHeadings.filter((text) => /bắt đầu\s+\d{1,2}:\d{2}/i.test(text));
        expect(withStartTime.length).toBeGreaterThanOrEqual(2);
      });

      await page.step("Bấm một worker đang chạy và kiểm tra bảng chi tiết", async () => {
        // Pick the worker starting at 45% progress so it stays running during pause/resume.
        await page.click({ role: "button", nameContains: "Khung chat và giọng nói", within: PLAN });
        await page.waitElement(WORKER);
        await page.waitElement({ role: "heading", name: "Khung chat và giọng nói", within: WORKER });
        await page.waitText("Nhiệm vụ", WORKER);
        await page.waitText("Dựng khung chat, ô nhập", WORKER);
      });

      await page.step("Tạm dừng rồi cho worker chạy tiếp", async () => {
        const pauseBtn: Query = { role: "button", name: "Tạm dừng", within: WORKER };
        const resumeBtn: Query = { role: "button", name: "Chạy tiếp", within: WORKER };
        await page.click(pauseBtn);
        await page.waitElement(resumeBtn);
        await page.waitGone(pauseBtn);
        await page.waitText("Tạm dừng", WORKER);

        await page.click(resumeBtn);
        await page.waitElement(pauseBtn);
        await page.waitGone(resumeBtn);
        await page.waitText("Đang làm", WORKER);
      });
    }));
});
