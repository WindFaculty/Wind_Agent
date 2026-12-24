import { describe, expect, test } from "bun:test";
import { createSuite, type Query } from "./page";

const runCase = createSuite();
const PLACES: Query = { role: "region", name: "Nơi chạy" };
const ACTIVITY: Query = { role: "region", name: "Hoạt động" };
const FILTER: Query = { role: "group", name: "Loại thao tác", within: ACTIVITY };
const SLIDER: Query = { role: "slider", name: "Vị trí trong nhật ký", within: ACTIVITY };

describe("Trang Máy ảo", () => {
  test("9. Chọn máy, đổi bộ lọc nhật ký, tua lại và không có nút điều khiển máy", () =>
    runCase("machines-select-filter-replay-readonly", async (page) => {
      await page.step("Chuyển sang trang Máy ảo và chọn máy", async () => {
        await page.goPage("Máy ảo");
        await page.waitElement(PLACES);

        await page.click({ role: "button", nameContains: "Máy của bạn", within: PLACES });
        await page.waitElement({ role: "heading", name: "Máy của bạn", within: ACTIVITY });
        expect(await page.queryOne(SLIDER)).toBeNull();

        await page.click({ role: "button", nameContains: "Máy ảo 1", within: PLACES });
        await page.waitElement({ role: "heading", name: "Máy ảo 1", within: ACTIVITY });
      });

      await page.step("Đổi sang hình trực tiếp; host giả không có hình nên báo lý do, rồi xem lại", async () => {
        const mode: Query = { role: "group", name: "Chế độ màn hình", within: ACTIVITY };
        await page.click({ role: "button", name: "Trực tiếp", within: mode });
        await page.waitElement({ role: "alert", within: ACTIVITY });
        await page.click({ role: "button", name: "Xem lại", within: mode });
        await page.waitElement({ role: "figure", within: ACTIVITY });
        await page.waitElement(SLIDER);
      });

      await page.step("Đổi bộ lọc nhật ký giữa Lệnh, Giao diện và Tất cả", async () => {
        const cmdBtn: Query = { role: "button", namePattern: "^Lệnh\\s+\\d+$", within: FILTER };
        const guiBtn: Query = { role: "button", namePattern: "^Giao diện\\s+\\d+$", within: FILTER };
        const allBtn: Query = { role: "button", namePattern: "^Tất cả\\s+\\d+$", within: FILTER };

        await page.click(cmdBtn);
        expect((await page.queryOne(cmdBtn))?.pressed).toBe("true");
        const cmdCounts = await page.eval<{ total: number; commands: number; gui: number }>(
          `(() => {
            const root = findOne(${JSON.stringify(ACTIVITY)});
            const items = [...root.querySelectorAll("ol > li")];
            return {
              total: items.length,
              commands: items.filter((li) => li.querySelector('[aria-label="Lệnh"]')).length,
              gui: items.filter((li) => li.querySelector('[aria-label="Giao diện"]')).length,
            };
          })()`,
        );
        expect(cmdCounts.total).toBeGreaterThan(0);
        expect(cmdCounts.commands).toBe(cmdCounts.total);
        expect(cmdCounts.gui).toBe(0);

        await page.click(guiBtn);
        expect((await page.queryOne(guiBtn))?.pressed).toBe("true");
        const guiCounts = await page.eval<{ total: number; commands: number; gui: number }>(
          `(() => {
            const root = findOne(${JSON.stringify(ACTIVITY)});
            const items = [...root.querySelectorAll("ol > li")];
            return {
              total: items.length,
              commands: items.filter((li) => li.querySelector('[aria-label="Lệnh"]')).length,
              gui: items.filter((li) => li.querySelector('[aria-label="Giao diện"]')).length,
            };
          })()`,
        );
        expect(guiCounts.total).toBeGreaterThan(0);
        expect(guiCounts.gui).toBe(guiCounts.total);
        expect(guiCounts.commands).toBe(0);

        await page.click(allBtn);
        expect((await page.queryOne(allBtn))?.pressed).toBe("true");
      });

      await page.step("Tua lại nhật ký màn hình rồi quay về Mới nhất", async () => {
        const latestBtn: Query = { role: "button", name: "Mới nhất", within: ACTIVITY };
        expect((await page.queryOne(latestBtn))?.pressed).toBe("true");
        const beforeValue = Number((await page.waitElement(SLIDER)).value);
        expect(beforeValue).toBeGreaterThan(0);

        await page.click({ role: "button", name: "Phát lại", within: ACTIVITY });
        await page.waitElement({ role: "button", name: "Dừng phát lại", within: ACTIVITY });
        expect((await page.queryOne(latestBtn))?.pressed).toBe("false");
        const startedValue = Number((await page.waitElement(SLIDER)).value);
        expect(startedValue).toBeLessThan(beforeValue);

        // Wait for replay playback (STEP_MS = 900 ms) to move forward at least one step.
        await page.waitFor(
          async () => (Number((await page.queryOne(SLIDER))?.value ?? "-1") > startedValue ? true : false),
          "tua lại tiến thêm ít nhất một bước",
          4000,
        );

        await page.click(latestBtn);
        await page.waitFor(
          async () => ((await page.queryOne(latestBtn))?.pressed === "true" ? true : false),
          "nút Mới nhất bật lại",
        );
      });

      await page.step("Khẳng định không có nút điều khiển máy", async () => {
        const buttons = await page.queryAll({ role: "button", within: ACTIVITY });
        const forbidden = /điều khiển|tiếp quản|bàn phím|gửi phím|chuột|nhập liệu/i;
        for (const button of buttons) {
          expect(forbidden.test(button.name)).toBe(false);
        }
        const interactiveInFigure = await page.eval<number>(
          `(() => {
            const fig = findOne(${JSON.stringify({ role: "figure", within: ACTIVITY })});
            return fig ? fig.querySelectorAll("button, input, textarea, select, [tabindex]").length : -1;
          })()`,
        );
        expect(interactiveInFigure).toBe(0);
      });
    }));

  test("14. Chỉ xóa được máy đang tắt, và phải xác nhận", () =>
    runCase("machines-delete", async (page) => {
      const item: Query = { role: "listitem", textContains: "Máy ảo 1", within: PLACES };
      const remove: Query = { role: "button", name: "Xóa máy", within: item };

      await page.step("Máy đang chạy và máy dùng chung không có nút xóa", async () => {
        await page.goPage("Máy ảo");
        await page.waitElement(item);
        expect(await page.queryOne(remove)).toBeNull();
      });

      await page.step("Tắt máy, bấm xóa rồi giữ lại", async () => {
        await page.click({ role: "switch", name: "Tắt Máy ảo 1", within: item });
        const stop: Query = { role: "button", name: "Tắt máy", within: item };
        if (await page.queryOne(stop)) await page.click(stop);
        await page.click(remove);
        await page.waitText("không lấy lại được", item);
        await page.click({ role: "button", name: "Giữ lại", within: item });
        await page.waitElement(item);
      });

      await page.step("Xóa máy", async () => {
        await page.click(remove);
        await page.click(remove);
        await page.waitGone(item);
      });
    }));
});
