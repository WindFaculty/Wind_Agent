/** Shared rules for the assistant and the voice state visible to clients. */
import { expect } from "bun:test";

import type { Scenario } from "../suite";

const until = async (condition: () => boolean, label: string): Promise<void> => {
  const end = Date.now() + 10_000;
  while (!condition()) {
    if (Date.now() > end) throw new Error(`Chờ quá lâu: ${label}`);
    await new Promise((resolve) => setTimeout(resolve, 2));
  }
};

export const assistantScenarios: Scenario[] = [
  {
    name: "trợ lý: đổi chế độ, phát trạng thái, lịch sử và xác nhận hết hạn",
    needs: [
      "assistant.status",
      "assistant.mode.set",
      "assistant.history.list",
      "assistant.confirm",
      "voice.call.get",
    ],
    async run({ api }) {
      const status = await api.assistant.status({});
      const changed: string[] = [];
      await api.event.subscribe(
        [{ topic: "assistant", since: status.watermark }],
        (event) => {
          if (event.type === "status.changed") changed.push(event.data.mode);
        },
        { onResync: async () => (await api.assistant.status({})).watermark },
      );
      const guide = await api.assistant.mode.set({ mode: "guide" });
      expect(guide.mode).toBe("guide");
      await until(() => changed.includes("guide"), "status.changed guide");
      expect((await api.assistant.status({})).status.mode).toBe("guide");

      const ids: string[] = [];
      let cursor: string | undefined;
      for (let pages = 0; pages < 10; pages += 1) {
        const page = await api.assistant.history.list({
          limit: 1,
          ...(cursor !== undefined && { cursor }),
        });
        expect(page.items.length).toBeLessThanOrEqual(1);
        for (const entry of page.items) ids.push(String(entry.entry_id));
        cursor = page.next_cursor;
        if (cursor === undefined) break;
      }
      expect(new Set(ids).size).toBe(ids.length);

      await expect(
        api.assistant.confirm({ confirm_id: "missing-contract", approved: false }),
      ).rejects.toMatchObject({ code: "approval_expired" });

      const voice = await api.voice.call.get({});
      expect(voice.active).toBeUndefined();
      expect(voice.paused).toBeUndefined();
      expect(voice.watermark.seq).toBeGreaterThanOrEqual(0);
      await expect(
        api.voice.call.start({ target: { kind: "session", session_id: "ses_contract" } }),
      ).rejects.toMatchObject({ code: "unsupported" });
      expect((await api.voice.call.get({})).active).toBeUndefined();
    },
  },
];
