import { describe, expect, it } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { createMockHost } from "../../ipc/mock";
import { FIXTURE_ROOT } from "../../ipc/mock/fixtures";
import { VmResourcesPanel } from "./VmResourcesPanel";
import { VmSpecFields, defaultVmSessionChoice } from "./VmSessionFields";
import { vmText } from "./vmText";

describe("VmResourcesPanel", () => {
  it("hiển thị vCPU, RAM hiện tại/tối thiểu/tối đa, bước 512 MiB, công tắc tự co giãn và gợi ý", () => {
    const markup = renderToStaticMarkup(
      <VmResourcesPanel
        resources={{
          session_id: "s1",
          running: true,
          online_vcpu: 2,
          max_vcpu: 8,
          mem_total_mib: 4096,
          mem_available_mib: 2048,
          mem_target_mib: 4096,
          mem_min_mib: 2048,
          mem_capacity_mib: 8192,
          autoscale_cpu: true,
          autoscale_memory: true,
        }}
        busy={false}
        onSetVcpu={() => {}}
        onSetAutoscale={() => {}}
        onSetMemory={() => {}}
        onSetAutoscaleMemory={() => {}}
      />,
    );
    expect(markup).toContain('data-testid="vm-live-resources"');
    expect(markup).toContain(vmText.liveResources);
    expect(markup).toContain(vmText.liveVcpuValue(2, 8));
    expect(markup).toContain(vmText.liveRamValue(4096, 2048));
    expect(markup).toContain(vmText.liveMemory);
    expect(markup).toContain(vmText.liveMemoryValue(4096, 2048, 8192));
    expect(markup).toContain(vmText.liveRamNote);
    expect(markup).toContain(vmText.autoscaleCpu);
    expect(markup).toContain(vmText.autoscaleMemory);
    expect(markup).toContain(vmText.autoscaleManualHint);
    expect(markup).toContain(vmText.autoscaleMemoryManualHint);
    expect(markup).toContain(vmText.liveVcpuApply);
    expect(markup).toContain(vmText.liveMemoryApply);
    expect(markup).toContain('type="range"');
    expect(markup).toContain('min="1"');
    expect(markup).toContain('max="8"');
    expect(markup).toContain('step="512"');
    expect(markup).toContain("checked");
  });

  it("hiển thị đĩa máy ảo dùng chung và mức dùng/giới hạn cgroup của phiên", () => {
    const markup = renderToStaticMarkup(
      <VmResourcesPanel
        resources={{
          session_id: "s1",
          running: true,
          online_vcpu: 2,
          max_vcpu: 4,
          mem_total_mib: 4096,
          mem_available_mib: 2048,
          mem_target_mib: 2048,
          mem_min_mib: 2048,
          mem_capacity_mib: 4096,
          autoscale_cpu: true,
          autoscale_memory: true,
          disk_total_bytes: 4 * 1024 * 1024 * 1024,
          disk_free_bytes: 3 * 1024 * 1024 * 1024,
          session_usage: {
            cpu_usage_usec: 2_500_000,
            memory_bytes: 128 * 1024 * 1024,
            cpu_max_quota_us: 100_000,
            cpu_max_period_us: 100_000,
            memory_max_bytes: 512 * 1024 * 1024,
          },
        }}
        busy={false}
        onSetVcpu={() => {}}
        onSetAutoscale={() => {}}
        onSetMemory={() => {}}
        onSetAutoscaleMemory={() => {}}
      />,
    );
    expect(markup).toContain(vmText.liveDisk);
    expect(markup).toContain(vmText.liveSessionUsage);
    expect(markup).toContain(vmText.liveSessionUsageValue("2.5", "128 MiB"));
    expect(markup).toContain(vmText.liveSessionLimitsValue("100%", "512 MiB"));
  });

  it("hiện lỗi backend và khi máy ảo chưa chạy vẫn hiện tối đa và vô hiệu hoá điều khiển", () => {
    const markup = renderToStaticMarkup(
      <VmResourcesPanel
        resources={{
          session_id: "s1",
          running: false,
          max_vcpu: 4,
          mem_target_mib: 2048,
          mem_min_mib: 2048,
          mem_capacity_mib: 4096,
          autoscale_cpu: false,
          autoscale_memory: false,
        }}
        error="guest chưa nhả được RAM: Kernel cần MEMORY_HOTREMOVE"
        busy={false}
        onSetVcpu={() => {}}
        onSetAutoscale={() => {}}
        onSetMemory={() => {}}
        onSetAutoscaleMemory={() => {}}
      />,
    );
    expect(markup).toContain(vmText.liveVcpuValue(undefined, 4));
    expect(markup).toContain(vmText.liveMemoryValue(2048, 2048, 4096));
    expect(markup).toContain("guest chưa nhả được RAM: Kernel cần MEMORY_HOTREMOVE");
    expect(markup).toContain("disabled");
  });
});

describe("vm/resources, vm/resources_set (host giả lập)", () => {
  it("đọc và đổi vCPU online, RAM, công tắc tự co giãn cho phiên máy ảo", async () => {
    const host = createMockHost();
    const workspace = await host.call("workspace/open", { path: FIXTURE_ROOT });
    const model = { provider_id: "mock", model_id: "mock-model" };
    const session = await host.call("session/new", {
      workspace_id: workspace.workspace_id,
      model_ref: model,
      title: "Agent VM",
      execution: "vm",
      vm: {
        processors: 4,
        ram_mib: 4096,
        ram_max_mib: 8192,
        scratch_gib: 8,
        root_workload: false,
        network: "default",
      },
    });

    const initial = await host.call("vm/resources", { session_id: session.session_id });
    expect(initial.running).toBe(true);
    expect(initial.max_vcpu).toBe(4);
    expect(initial.online_vcpu).toBe(4);
    expect(initial.mem_total_mib).toBe(4096);
    expect(initial.mem_available_mib).toBeGreaterThan(0);
    expect(initial.mem_target_mib).toBe(4096);
    expect(initial.mem_min_mib).toBe(4096);
    expect(initial.mem_capacity_mib).toBe(8192);
    expect(initial.autoscale_cpu).toBe(true);
    expect(initial.autoscale_memory).toBe(true);

    const changed = await host.call("vm/resources_set", {
      session_id: session.session_id,
      vcpu: 2,
      autoscale_cpu: false,
    });
    expect(changed.online_vcpu).toBe(2);
    expect(changed.autoscale_cpu).toBe(false);

    const moreRam = await host.call("vm/resources_set", {
      session_id: session.session_id,
      memory_mib: 4608,
    });
    expect(moreRam.mem_target_mib).toBe(4608);
    expect(moreRam.autoscale_memory).toBe(false);

    const autoOn = await host.call("vm/resources_set", {
      session_id: session.session_id,
      autoscale_memory: true,
    });
    expect(autoOn.autoscale_memory).toBe(true);

    await expect(
      host.call("vm/resources_set", {
        session_id: session.session_id,
        memory_mib: 3072,
      }),
    ).rejects.toThrow("MEMORY_HOTREMOVE");

    const again = await host.call("vm/resources", { session_id: session.session_id });
    expect(again.online_vcpu).toBe(2);
    expect(again.autoscale_cpu).toBe(false);
    expect(again.mem_target_mib).toBe(4608);

    const hostSession = await host.call("session/new", {
      workspace_id: workspace.workspace_id,
      model_ref: model,
      title: "Host",
      execution: "host",
    });
    const hostResources = await host.call("vm/resources", {
      session_id: hostSession.session_id,
    });
    expect(hostResources.running).toBe(false);
    expect(hostResources.online_vcpu).toBeUndefined();
  });
});

describe("VmSpecFields vCPU và RAM tối đa", () => {
  it("chỉ cho chọn vCPU tối đa 1/2/4/8, có RAM tối đa và root bật mặc định", () => {
    const markup = renderToStaticMarkup(
      <VmSpecFields
        value={{ ...defaultVmSessionChoice, processors: 4 }}
        onChange={() => {}}
      />,
    );
    expect(markup).toContain(vmText.vcpuMax);
    for (const option of ["1", "2", "4", "8"]) {
      expect(markup).toContain(`value="${option}"`);
    }
    expect(markup).not.toContain('value="64"');
    expect(markup).toContain(vmText.ramMaxGib);
    expect(markup).toContain(vmText.ramMaxAuto);
    expect(defaultVmSessionChoice.rootWorkload).toBe(true);
    expect(markup).toContain(vmText.rootWorkload);
    expect(markup).toContain("checked");
  });
});
