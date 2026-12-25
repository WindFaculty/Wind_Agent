import { resolve } from "node:path";
import { describe, test } from "bun:test";

import { oldDataTest } from "./host/old-data";
import { openHost, unusable } from "./host/open";
import { machineServiceTest } from "./host/machines";
import { serviceTests } from "./host/services";
import { contractSuite } from "./suite";

const binary =
  process.env["WINDAGENT_HOST_BIN"] ??
  resolve(import.meta.dir, "../../../../target/debug/windagent-runtime-host.exe");

const reason = await unusable(binary);
if (reason) {
  console.warn(`Bỏ qua hợp đồng trên host thật: ${reason}.`);
  describe("hợp đồng v4: host thật", () => test.skip("không chạy được", () => undefined));
} else {
  describe("dữ liệu v4", () => oldDataTest(binary));
  describe("service riêng", () => {
    serviceTests(binary);
    machineServiceTest(binary);
  });
  await contractSuite("host thật", openHost(binary));
}
