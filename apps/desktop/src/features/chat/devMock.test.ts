import { expect, test } from "bun:test";
import { buildStressSession } from "./devMock";

test("dev stress fixture keeps 2,000 measured turns ready for the virtualiser", () => {
  const record = buildStressSession("stress", 2000);
  expect(record.turns).toHaveLength(2000);
  expect(record.turns[0]?.itemIds).toHaveLength(3);
  expect(Object.keys(record.items)).toHaveLength(6000);
  expect(record.turns.at(-1)?.turnId).toBe("stress-turn-1999");
});
