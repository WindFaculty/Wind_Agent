import { rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { describe, expect, test } from "bun:test";
import { createSuite, type Page, type Query } from "./page";

const runCase = createSuite();
const CHAT: Query = { role: "region", name: "Trò chuyện với agent chính" };
const PLAN: Query = { role: "region", name: "Kế hoạch" };
const INPUT: Query = { role: "textbox", name: "Tin nhắn cho agent chính", within: CHAT };
const SEND: Query = { role: "button", name: "Gửi", within: CHAT };
const STOP: Query = { role: "button", name: "Dừng", within: CHAT };
const NEW_CHAT: Query = { role: "button", name: "Hội thoại mới", within: CHAT };

// Valid 1x1 PNG image for attachment test.
const PNG_1X1_BASE64 =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

async function sendText(page: Page, text: string): Promise<void> {
  await page.fill(INPUT, text);
  await page.click(SEND);
}

describe("Trang Agent", () => {
  test("2. Tạo hội thoại, gửi tin hiện dần, dừng giữa lượt và nhắn thêm khi đang chạy", () =>
    runCase(
      "agent-chat-stream-stop-steer",
      async (page) => {
        await page.step("Tạo hội thoại mới và theo dõi chữ hiện dần", async () => {
          await page.click(NEW_CHAT);
          await page.waitText("Nói điều bạn muốn làm.", CHAT);
          await page.eval<boolean>(
            `(() => {
              const root = findOne(${JSON.stringify(CHAT)});
              const lens = [];
              window.__e2eStreamLens = lens;
              const record = () => {
                const replies = [...root.querySelectorAll("article")].filter((a) => norm(a.innerText).startsWith("Agent chính"));
                const last = replies.at(-1);
                if (!last) return;
                const len = norm(last.innerText).length;
                if (len > 0 && lens.at(-1) !== len) lens.push(len);
              };
              const obs = new MutationObserver(record);
              obs.observe(root, { childList: true, subtree: true, characterData: true });
              window.__e2eStreamObs = obs;
              return true;
            })()`,
          );
          await sendText(page, "Kiểm tra phần đăng nhập");
          await page.waitElement({ role: "status", within: CHAT });
          await page.waitGone({ role: "status", within: CHAT }, 15_000);
          await page.waitText("12 test", CHAT);
          await page.waitText("refresh()", CHAT);
          await page.waitText("Trên máy của bạn", CHAT);
          const lens = await page.eval<number[]>(
            `(() => { window.__e2eStreamObs?.disconnect(); return window.__e2eStreamLens ?? []; })()`,
          );
          expect(lens.length).toBeGreaterThanOrEqual(2);
          const first = lens[0] ?? 0;
          const last = lens.at(-1) ?? 0;
          expect(last).toBeGreaterThan(first);
        });

        await page.step("Dừng giữa lượt đang chạy", async () => {
          await sendText(page, "Chạy lượt để thử dừng");
          await page.waitElement(STOP);
          await page.click(STOP);
          await page.waitGone(STOP);
          await page.waitText("Bạn đã dừng lượt này.", CHAT);
        });

        await page.step("Nhắn thêm khi lượt đang chạy", async () => {
          await sendText(page, "Kiểm tra lại phần đăng nhập");
          await page.waitElement(STOP);
          await sendText(page, "Ưu tiên kiểm tra token hết hạn");
          await page.waitGone(STOP, 15_000);
          await page.waitText("Mình đổi hướng theo yêu cầu", CHAT);
          await page.waitText("Ưu tiên kiểm tra token hết hạn", CHAT);
        });
      },
      "/?kich-ban=chat",
    ));

  test("3. Yêu cầu quyền ở khung kế hoạch: từ chối, cho phép lần này và luôn cho phép", () =>
    runCase(
      "agent-approval-decisions",
      async (page) => {
        const card: Query = {
          role: "region",
          name: "Yêu cầu quyền",
          textContains: "Đẩy nhánh fix/login lên remote origin.",
          within: PLAN,
        };

        await page.step("Từ chối yêu cầu quyền", async () => {
          await page.click(NEW_CHAT);
          await sendText(page, "Đẩy nhánh lần 1");
          await page.waitElement(card);
          await page.waitElement({ role: "button", name: "Cho phép lần này", within: card });
          await page.waitElement({ role: "button", name: "Luôn cho phép", within: card });
          await page.click({ role: "button", name: "Từ chối", within: card });
          await page.waitGone(card);
          await page.waitGone(STOP, 10_000);
          await page.waitText("Mình chưa đẩy gì lên remote.", CHAT);
        });

        await page.step("Cho phép lần này", async () => {
          await sendText(page, "Đẩy nhánh lần 2");
          await page.waitElement(card);
          await page.click({ role: "button", name: "Cho phép lần này", within: card });
          await page.waitGone(card);
          await page.waitGone(STOP, 10_000);
          await page.waitText("Đã đẩy nhánh fix/login", CHAT);
        });

        await page.step("Luôn cho phép và kiểm tra lượt sau không hỏi lại", async () => {
          await sendText(page, "Đẩy nhánh lần 3");
          await page.waitElement(card);
          await page.click({ role: "button", name: "Luôn cho phép", within: card });
          await page.waitGone(card);
          await page.waitGone(STOP, 10_000);

          await sendText(page, "Đẩy nhánh lần 4");
          await page.waitElement(STOP);
          await page.waitGone(STOP, 10_000);
          expect(await page.queryOne(card)).toBeNull();
        });
      },
      "/?kich-ban=approval",
    ));

  test("4. Bộ gõ tiếng Việt: Enter khi đang ghép chữ không gửi, Enter sau đó mới gửi", () =>
    runCase(
      "agent-vietnamese-ime",
      async (page) => {
        await page.step("Enter trong lúc isComposing không được gửi tin", async () => {
          await page.click(NEW_CHAT);
          await page.focus(INPUT);
          await page.session.send("Input.imeSetComposition", {
            text: "tiếng",
            selectionStart: 5,
            selectionEnd: 5,
          });
          await page.waitFor(
            async () => ((await page.queryOne(INPUT))?.value === "tiếng" ? true : false),
            "ô nhập hiện chữ đang ghép",
            3000,
          );
          await page.pressKey("Enter");
          // Brief settle window to ensure no turn starts after composing Enter.
          await Bun.sleep(250);
          expect(await page.queryAll({ role: "article", within: CHAT })).toHaveLength(0);
          expect(await page.queryOne({ role: "status", within: CHAT })).toBeNull();
          expect((await page.queryOne(INPUT))?.value).toContain("tiếng");
        });

        await page.step("Chốt chữ bằng Input.insertText rồi Enter sẽ gửi tin", async () => {
          await page.session.send("Input.insertText", { text: "tiếng Việt" });
          await page.waitFor(async () => ((await page.queryOne(INPUT))?.value === "tiếng Việt" ? true : false), "ô nhập nhận chữ tiếng Việt", 3000);
          await page.pressKey("Enter");
          await page.waitText("tiếng Việt", CHAT);
          await page.waitFor(async () => ((await page.queryOne(INPUT))?.value === "" ? true : false), "ô nhập trống sau khi gửi", 3000);
        });
      },
      "/?kich-ban=chat",
    ));

  test("5. Hội thoại dài: bấm Xem phần cũ hơn hiện phần cũ và vị trí đọc không nhảy quá 4 px", () =>
    runCase(
      "agent-load-older-scroll-anchor",
      async (page) => {
        const title = "Hội thoại dài kiểm tra cuộn";

        await page.step("Tạo hội thoại vượt quá 50 mục để có phân trang phần cũ hơn", async () => {
          await page.click(NEW_CHAT);
          await sendText(page, title);
          await page.waitElement(STOP);
          // Steering while the approval turn pauses appends user_message items immediately.
          for (let index = 1; index <= 54; index++) {
            await page.focus(INPUT);
            await page.session.send("Input.insertText", { text: `Tin bổ sung số ${index}` });
            await page.pressKey("Enter");
            await page.waitFor(
              async () => ((await page.queryOne(INPUT))?.value === "" ? true : false),
              `gửi tin bổ sung ${index}`,
              3000,
              15,
            );
          }
          await page.click(STOP);
          await page.waitGone(STOP);
          await page.waitText("Bạn đã dừng lượt này.", CHAT);
        });

        await page.step("Chuyển sang hội thoại khác rồi mở lại để lấy trang mới nhất kèm nút Xem phần cũ hơn", async () => {
          await page.click({ role: "button", nameContains: title, within: CHAT });
          await page.click({ role: "button", nameContains: "Làm lại giao diện" });
          await page.waitText("Kế hoạch có 4 bước", CHAT);
          // Wait for src/shared/api/live.ts KEEP_MS (10_000 ms) cache eviction so reopening calls session.get.
          await Bun.sleep(10_300);
          await page.click({ role: "button", nameContains: "Làm lại giao diện", within: CHAT });
          await page.click({ role: "button", nameContains: title });
          await page.waitElement({ role: "button", name: "Xem phần cũ hơn", within: CHAT });
        });

        await page.step("Bấm Xem phần cũ hơn và kiểm tra vị trí đọc không nhảy quá 4 px", async () => {
          const olderBtn: Query = { role: "button", name: "Xem phần cũ hơn", within: CHAT };
          const before = await page.eval<{ anchorText: string; top: number; hasFirst: boolean }>(
            `(async () => {
              const btn = findOne(${JSON.stringify(olderBtn)});
              let scroller = btn.parentElement;
              while (scroller && !["auto", "scroll"].includes(getComputedStyle(scroller).overflowY)) {
                scroller = scroller.parentElement;
              }
              scroller.scrollTop = 0;
              await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
              const articles = [...scroller.querySelectorAll("article")];
              const anchor = articles[0];
              return {
                anchorText: norm(anchor.innerText),
                top: anchor.getBoundingClientRect().top - scroller.getBoundingClientRect().top,
                hasFirst: articles.some((a) => norm(a.innerText).includes(${JSON.stringify(title)})),
              };
            })()`,
          );
          expect(before.hasFirst).toBe(false);

          await page.click(olderBtn);
          await page.waitText(title, CHAT);

          const afterTop = await page.eval<number>(
            `(async () => {
              await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
              const root = findOne(${JSON.stringify(CHAT)});
              const articles = [...root.querySelectorAll("article")];
              const anchor = articles.find((a) => norm(a.innerText) === ${JSON.stringify(before.anchorText)});
              let scroller = anchor.parentElement;
              while (scroller && !["auto", "scroll"].includes(getComputedStyle(scroller).overflowY)) {
                scroller = scroller.parentElement;
              }
              return anchor.getBoundingClientRect().top - scroller.getBoundingClientRect().top;
            })()`,
          );
          const jump = Math.abs(afterTop - before.top);
          expect(jump).toBeLessThanOrEqual(4);
        });
      },
      "/?kich-ban=approval",
    ));

  test("6. Đính kèm một ảnh PNG nhỏ bằng DOM.setFileInputFiles rồi gửi", () =>
    runCase(
      "agent-attach-png",
      async (page) => {
        const pngPath = join(tmpdir(), `windagent-e2e-anh-${Date.now()}.png`);
        const fileName = basename(pngPath);
        writeFileSync(pngPath, Buffer.from(PNG_1X1_BASE64, "base64"));
        try {
          await page.step("Đính kèm ảnh PNG vào ô soạn tin", async () => {
            await page.click(NEW_CHAT);
            await page.setFileInput(CHAT, [pngPath]);
            await page.waitElement({ role: "img", name: fileName, within: CHAT });
            await page.waitElement({ role: "button", name: `Bỏ ${fileName}`, within: CHAT });
          });

          await page.step("Gửi tin kèm ảnh và kiểm tra ảnh hiện trong hội thoại", async () => {
            await sendText(page, "Xem ảnh lỗi giúp mình");
            await page.waitText("Xem ảnh lỗi giúp mình", CHAT);
            await page.waitFor(
              () =>
                page.eval<boolean>(
                  `(() => {
                    const imgs = findAll(${JSON.stringify({ role: "img", name: fileName, within: { role: "article", within: CHAT } })});
                    return imgs.some((img) => img.complete && img.naturalWidth > 0);
                  })()`,
                ),
              "ảnh đính kèm hiển thị trong tin đã gửi",
            );
            await page.waitGone(STOP, 10_000);
            await page.waitText("nút Lưu", CHAT);
          });
        } finally {
          try { rmSync(pngPath, { force: true }); } catch { /* Ignore temp file cleanup failure. */ }
        }
      },
      "/?kich-ban=images",
    ));

  test("16. Dịch vụ nền dừng đột ngột: thanh trạng thái báo rồi tự hết", () =>
    runCase(
      "agent-service-down",
      async (page) => {
        const down: Query = { role: "status", textContains: "Phân tích mã đang" };
        await page.step("Gửi việc làm dịch vụ phân tích mã dừng", async () => {
          await sendText(page, "Hàm refresh được gọi ở đâu?");
          await page.waitElement(down, 15_000);
        });
        await page.step("Dịch vụ chạy lại, lượt vẫn xong", async () => {
          await page.waitText("Dịch vụ phân tích mã đã hồi phục.", CHAT, 15_000);
          await page.waitGone(down);
        });
      },
      "/?kich-ban=service_down",
    ));
});
