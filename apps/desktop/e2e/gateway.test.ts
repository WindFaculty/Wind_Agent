import { describe, expect, test } from "bun:test";
import { createSuite, type Query } from "./page";

const runCase = createSuite();
const GATEWAY: Query = { role: "region", name: "Gateway" };
const TABS: Query = { role: "navigation", name: "Phần của Gateway", within: GATEWAY };

describe("Trang Gateway", () => {
  test("10. Đủ năm tab, tắt rồi bật model, đổi thứ tự Auto model và tab Log có dòng", () =>
    runCase("gateway-tabs-model-auto-log", async (page) => {
      await page.step("Mở trang Gateway và kiểm tra đủ năm tab", async () => {
        await page.goPage("Gateway");
        await page.waitElement(TABS);
        const tabButtons = await page.queryAll({ role: "button", within: TABS });
        expect(tabButtons.map((tab) => tab.name)).toEqual(["Dashboard", "Provider", "Model", "Auto model", "Log"]);
      });

      await page.step("Dashboard rộng bằng khung và đổi số liệu theo khoảng thời gian", async () => {
        const sizes = await page.eval<{ pane: number; content: number }>(
          `(() => {
            const pane = findOne(${JSON.stringify(GATEWAY)});
            const content = pane.querySelector("nav").nextElementSibling;
            return { pane: pane.clientWidth, content: content.firstElementChild.offsetWidth + content.offsetWidth - content.clientWidth };
          })()`,
        );
        expect(sizes.content).toBe(sizes.pane);
        await page.waitText("Theo model, hôm nay", GATEWAY);
        await page.click({ role: "button", name: "7 ngày", within: GATEWAY });
        await page.waitText("Theo model, 7 ngày gần đây", GATEWAY);
        await page.click({ role: "button", name: "Yêu cầu", within: GATEWAY });
        await page.waitText("Có lỗi", GATEWAY);
        await page.click({ role: "button", name: "Kiểm tra tất cả", within: GATEWAY });
        await page.waitText("Kiểm tra kết nối", GATEWAY);
      });

      await page.step("Đăng nhập rồi đăng xuất tài khoản Codex trong tab Provider", async () => {
        await page.click({ role: "button", name: "Provider", within: TABS });
        await page.click({ role: "button", name: "Đăng nhập", within: GATEWAY });
        await page.waitText("Đã đăng nhập", GATEWAY);
        await page.click({ role: "button", name: "OpenAI Codex", within: GATEWAY });
        const dialog: Query = { role: "dialog", name: "OpenAI Codex" };
        await page.click({ role: "button", name: "Đăng xuất", within: dialog });
        await page.waitText("Chưa đăng nhập.", dialog);
        await page.click({ role: "button", name: "Đóng", within: dialog });
        await page.waitElement({ role: "button", name: "Đăng nhập", within: GATEWAY });
      });

      await page.step("Tắt rồi bật lại một model trong tab Model", async () => {
        await page.click({ role: "button", name: "Model", within: TABS });
        const disableSwitch: Query = { role: "switch", name: "Tắt Claude Opus 5.6", within: GATEWAY };
        const enableSwitch: Query = { role: "switch", name: "Bật Claude Opus 5.6", within: GATEWAY };

        expect((await page.waitElement(disableSwitch)).checked).toBe("true");
        await page.click(disableSwitch);
        expect((await page.waitElement(enableSwitch)).checked).toBe("false");
        await page.click(enableSwitch);
        expect((await page.waitElement(disableSwitch)).checked).toBe("true");
      });

      await page.step("Đổi thứ tự một model trong Auto model", async () => {
        await page.click({ role: "button", name: "Auto model", within: TABS });
        const standardTier: Query = { role: "region", name: "Tiêu chuẩn", within: GATEWAY };
        await page.waitElement(standardTier);

        const before = (await page.queryAll({ role: "listitem", within: standardTier })).map((item) => item.text);
        expect(before[0]).toContain("Claude Sonnet 5.6");
        expect(before[1]).toContain("GLM-5.3");

        await page.click({ role: "button", name: "Đưa GLM-5.3 lên", within: standardTier });
        await page.waitFor(async () => {
          const after = (await page.queryAll({ role: "listitem", within: standardTier })).map((item) => item.text);
          return after[0]?.includes("GLM-5.3") && after[1]?.includes("Claude Sonnet 5.6") ? after : false;
        }, "GLM-5.3 lên vị trí đầu tiên của mức Tiêu chuẩn");
      });

      await page.step("Mở tab Log và kiểm tra bảng có dòng dữ liệu", async () => {
        await page.click({ role: "button", name: "Log", within: TABS });
        await page.waitText("Log yêu cầu", GATEWAY);
        const rows = await page.waitFor(async () => {
          const list = await page.eval<string[]>(
            `(() => {
              const root = findOne(${JSON.stringify(GATEWAY)});
              return root ? [...root.querySelectorAll("tbody tr")].map((tr) => norm(tr.innerText)) : [];
            })()`,
          );
          const real = list.filter((row) => row.length > 0 && !row.includes("Không có yêu cầu nào khớp bộ lọc."));
          return real.length > 0 ? real : false;
        }, "tab Log có ít nhất một dòng");
        expect(rows.length).toBeGreaterThanOrEqual(1);
      });
    }));
});
