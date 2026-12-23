import { resolve } from "node:path";
import { describe, test } from "bun:test";

import { openHost, unusable } from "./host/open";
import { contractSuite } from "./suite";

const binary =
  process.env["WINDAGENT_HOST_BIN"] ??
  resolve(import.meta.dir, "../../../../target/debug/windagent-runtime-host.exe");

const reason = await unusable(binary);
if (reason) {
  console.warn(`Bỏ qua hợp đồng trên host thật: ${reason}.`);
  describe("hợp đồng v4: host thật", () => test.skip("không chạy được", () => undefined));
} else {
  // Nothing can start a plan on a fresh host yet.
  await contractSuite("host thật", openHost(binary), ["orchestration"]);
}
