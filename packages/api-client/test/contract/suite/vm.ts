/** Shared rules for machines: create, size, measure and remove. */
import { expect } from "bun:test";

import { newSession, type Scenario } from "../suite";

const until = async (condition: () => boolean, label: string): Promise<void> => {
  const end = Date.now() + 10_000;
  while (!condition()) {
    if (Date.now() > end) throw new Error(`Chờ quá lâu: ${label}`);
    await new Promise((resolve) => setTimeout(resolve, 2));
  }
};

export const vmScenarios: Scenario[] = [
  {
    name: "máy ảo: tạo, đổi cỡ, số liệu và xóa",
    needs: [
      "vm.list",
      "vm.create",
      "vm.status",
      "vm.resize",
      "vm.resource.get",
      "vm.start",
      "vm.stop",
      "vm.delete",
    ],
    async run({ api }) {
      const before = await api.vm.list({});
      expect(before.host.cpus).toBeGreaterThan(0);
      const updated: string[] = [];
      const deleted: string[] = [];
      await api.event.subscribe(
        [{ topic: "vms", since: before.watermark }],
        (event) => {
          if (event.type === "vm.updated" && "vm_id" in event.data) {
            updated.push(event.data.vm_id);
          }
          if (event.type === "vm.deleted") deleted.push(event.data.vm_id);
        },
        { onResync: async () => (await api.vm.list({})).watermark },
      );

      const name = "contract-vm";
      const created = await api.vm.create({ name, vcpus: 2, memory_mib: 1024, disk_gib: 4 });
      expect(created).toMatchObject({
        vm_id: name,
        state: "stopped",
        cpus: 2,
        memory_mib: 1024,
        disk_gib: 4,
      });
      await until(() => updated.includes(name), "vm.updated khi tạo");

      await expect(
        api.vm.create({ name, vcpus: 2, memory_mib: 1024, disk_gib: 4 }),
      ).rejects.toMatchObject({ code: "already_exists" });
      await expect(
        api.vm.create({ name: "host", vcpus: 2, memory_mib: 1024, disk_gib: 4 }),
      ).rejects.toMatchObject({ code: "invalid_params" });
      await expect(
        api.vm.create({ name: "default", vcpus: 2, memory_mib: 1024, disk_gib: 4 }),
      ).rejects.toMatchObject({ code: "already_exists" });
      await expect(
        api.vm.create({ name: "contract-bad", vcpus: 3, memory_mib: 1024, disk_gib: 4 }),
      ).rejects.toMatchObject({ code: "invalid_params" });
      await expect(
        api.vm.create({ name: "contract-bad", vcpus: 2, memory_mib: 1000, disk_gib: 4 }),
      ).rejects.toMatchObject({ code: "invalid_params" });

      await expect(
        api.vm.resize({ vm_id: name, vcpu: 0, ram_mib: 1024 }),
      ).rejects.toMatchObject({ code: "invalid_params" });
      const resized = await api.vm.resize({ vm_id: name, vcpu: 4, ram_mib: 2048 });
      expect(resized).toMatchObject({ cpus: 4, memory_mib: 2048 });
      const resources = await api.vm.resource.get({ vm_id: name });
      expect(resources).toMatchObject({
        vm_id: name,
        running: false,
        max_vcpu: 4,
        mem_min_mib: 2048,
        mem_target_mib: 2048,
      });
      const status = await api.vm.status({ vm_id: name });
      expect(status.vm.state).toBe("stopped");
      await expect(api.vm.stop({ vm_id: name })).rejects.toMatchObject({
        code: "invalid_state",
        details: { state: "stopped" },
      });
      const absent = { code: "not_found" };
      await expect(api.vm.start({ vm_id: "contract-none" })).rejects.toMatchObject(absent);
      await expect(api.vm.stop({ vm_id: "contract-none" })).rejects.toMatchObject(absent);
      const listed = await api.vm.list({});
      expect(listed.items.some((item) => item.vm.vm_id === name)).toBe(true);

      expect(await api.vm.delete({ vm_id: name, delete_data: true })).toEqual({});
      await until(() => deleted.includes(name), "vm.deleted");
      await expect(api.vm.status({ vm_id: name })).rejects.toMatchObject({ code: "not_found" });
    },
  },
  {
    name: "máy ảo dùng chung: là một máy, màn hình theo phiên",
    needs: ["vm.list", "vm.status", "vm.activity.list", "vm.exec.list", "vm.display.status", "vm.display.lease", "vm.delete"],
    async run({ api }) {
      const vm_id = "default";
      const { items } = await api.vm.list({});
      const listed = items.filter((item) => item.vm.vm_id === vm_id);
      expect(listed).toHaveLength(1);
      expect(listed[0]?.vm).toMatchObject({ name: "Máy ảo dùng chung" });
      expect(listed[0]?.vm.session_id).toBeUndefined();
      expect((await api.vm.status({ vm_id })).vm).toMatchObject({ vm_id, name: "Máy ảo dùng chung" });
      expect((await api.vm.activity.list({ vm_id })).items).toBeArray();
      expect((await api.vm.exec.list({ vm_id })).items).toBeArray();
      const missing = { code: "invalid_params", details: { field: "session_id" } };
      await expect(api.vm.display.status({ vm_id })).rejects.toMatchObject(missing);
      await expect(api.vm.display.open({ vm_id })).rejects.toMatchObject(missing);
      await expect(api.vm.display.lease({ vm_id, holder: "human" })).rejects.toMatchObject(missing);
      await expect(
        api.vm.display.status({ vm_id, session_id: "không có" }),
      ).rejects.toMatchObject({ code: "not_found" });
      await expect(api.vm.delete({ vm_id, delete_data: true })).rejects.toMatchObject({
        code: "unsupported",
      });
    },
  },
  {
    name: "máy ảo: đầu ra và hủy lệnh trả đúng mã lỗi",
    needs: ["session.create", "vm.create", "vm.delete", "vm.exec.output", "vm.exec.cancel"],
    async run(context) {
      const { api } = context;
      const absent = { code: "not_found" };
      const unsupported = { code: "unsupported", details: { field: "vm_id" } };

      await expect(
        api.vm.exec.output({ vm_id: "contract-none", exec_id: "exec_khong_co" }),
      ).rejects.toMatchObject(absent);
      await expect(
        api.vm.exec.cancel({ vm_id: "contract-none", exec_id: "exec_khong_co" }),
      ).rejects.toMatchObject(absent);

      const standalone = "contract-exec-vm";
      await api.vm.create({ name: standalone, vcpus: 2, memory_mib: 1024, disk_gib: 4 });
      try {
        for (const vm_id of ["host", "default", standalone]) {
          await expect(
            api.vm.exec.output({ vm_id, exec_id: "exec_khong_co" }),
          ).rejects.toMatchObject(unsupported);
          await expect(
            api.vm.exec.cancel({ vm_id, exec_id: "exec_khong_co" }),
          ).rejects.toMatchObject(unsupported);
        }
      } finally {
        await api.vm.delete({ vm_id: standalone, delete_data: true });
      }

      const session_id = await newSession(context);
      await expect(
        api.vm.exec.cancel({ vm_id: session_id, exec_id: "exec_khong_co" }),
      ).rejects.toMatchObject(absent);
      await expect(
        api.vm.exec.output({ vm_id: session_id, exec_id: "exec_khong_co" }),
      ).rejects.toMatchObject(absent);
    },
  },
];
