/**
 * Machines of the mock host: two sample machines, the one that sessions share,
 * the computer itself, their activity, commands and use over time. Sample content follows the approved
 * design mock. Screen frames are small SVG pictures made here.
 */
import type { MethodTypes } from "../../generated/methods";
import type {
  VmActivity,
  VmActivityKind,
  VmDisplayHolder,
  VmDisplayStatus,
  VmExec,
  VmMetricSample,
  VmStatus,
} from "../../generated/types";
import type { CancelTimer } from "../clock";
import { fail, invalid } from "../fail";
import { newestFirst } from "../page";
import type { Handlers, MockHost } from "../server";
import { MOCK_WORKSPACE_ID, type Store } from "../state";

const SAMPLE_MS = 2000;
const ACTION_MS = 3000;
/** Time between two output chunks printed by a running command. */
const PRINT_MS = 1000;
const KEPT_SAMPLES = 60;
/** Actions added while a screen watches, so that the timeline is seen to grow. */
const LIVE_ACTIONS = 4;
const SCREEN = { width: 640, height: 560 };
const GIB = 1024 ** 3;
const HOST_ID = "host";
/** The machine of every session that runs in one. */
export const SHARED_NAME = "default";

function checkMachineSizes(vcpus: number, memoryMib: number, diskGib?: number): void {
  if (![1, 2, 4, 8].includes(vcpus)) invalid("vcpus", "Số nhân chỉ nhận 1, 2, 4 hoặc 8.");
  if (memoryMib < 512) invalid("memory_mib", "Cần ít nhất 512 MiB RAM.");
  if (memoryMib % 128 !== 0) invalid("memory_mib", "RAM phải là bội của 128 MiB.");
  if (diskGib !== undefined && (diskGib < 1 || diskGib > 1024)) {
    invalid("disk_gib", "Đĩa phải từ 1 đến 1024 GiB.");
  }
}

/** Percent per sample; repeated when it runs out. */
const CPU = [22, 30, 28, 41, 55, 48, 62, 58, 71, 66, 49, 53, 60, 74, 68, 57, 61, 64];
const MEMORY = [31, 33, 36, 40, 41, 44, 47, 47, 52, 55, 55, 58, 57, 60, 62, 61, 63, 64];
const NETWORK = [4, 9, 2, 3, 18, 30, 12, 6, 4, 3, 5, 2, 2, 8, 14, 6, 3, 2];

interface Machine {
  vmId: string;
  title: string;
  workspaceId?: string;
  standalone?: boolean;
  running: boolean;
  cpus: number;
  memoryMib: number;
  diskGib: number;
  diskUsedGib: number;
  updatedMs: number;
}

interface Exec {
  vmId: string;
  exec: VmExec;
  output: string;
  /** Output the running command still prints, one event per chunk. */
  followup: string[];
  timer?: CancelTimer;
}

/** One line of a worker log: a command, or an action on the desktop. */
type Sample =
  | {
      at: string;
      who: Worker;
      command: string;
      output: string;
      running?: boolean;
      followup?: string[];
    }
  | {
      at: string;
      who: Worker;
      kind: VmActivityKind;
      summary: string;
      x: number;
      y: number;
      window: string;
      text?: string;
    };

const WORKERS = {
  a: { session: "ses_worker_a", name: "Khảo sát màn hình", vm: HOST_ID },
  b: { session: "ses_worker_b", name: "Khung trang và thanh bên", vm: "Máy ảo 1" },
  c: { session: "ses_worker_c", name: "Khung chat và giọng nói", vm: SHARED_NAME },
  d: { session: "ses_worker_d", name: "Cây thư mục và khung xem", vm: HOST_ID },
} as const;
type Worker = keyof typeof WORKERS;

const SAMPLES: Sample[] = [
  { at: "09:13:20", who: "a", command: "rg --files apps/desktop/src/features", output: "44 file" },
  {
    at: "09:26:10",
    who: "b",
    command: "bun run dev",
    output: "Máy chủ sẵn sàng tại http://localhost:1420\n",
    running: true,
    followup: ["Theo dõi thay đổi trong src/\n", "Sẵn sàng nhận yêu cầu\n"],
  },
  { at: "09:26:44", who: "d", command: "bun test src/features/files", output: "8 test đạt, 0 lỗi\n" },
  { at: "09:28:41", who: "b", kind: "launch_app", summary: "Mở localhost:1420 trong trình duyệt", x: 330, y: 76, window: "Trình duyệt", text: "http://localhost:1420" },
  { at: "09:30:05", who: "b", kind: "click", summary: "Bấm mục Agent ở thanh bên", x: 88, y: 192, window: "Agent" },
  { at: "09:31:18", who: "b", kind: "click", summary: "Bấm mục Quản lý ở thanh bên", x: 88, y: 236, window: "Quản lý" },
  { at: "09:34:12", who: "b", command: "bun test src/app/rail.test.tsx", output: "6 test đạt, 0 lỗi\n" },
  { at: "09:35:20", who: "c", kind: "click", summary: "Bấm vào ô nhập tin nhắn", x: 250, y: 512, window: "Agent" },
  { at: "09:35:24", who: "c", kind: "type_text", summary: "Gõ “Xin chào, kiểm tra ô nhập”", x: 250, y: 512, window: "Agent", text: "Xin chào, kiểm tra ô nhập" },
  { at: "09:35:27", who: "c", kind: "press_key", summary: "Nhấn Enter để gửi", x: 250, y: 512, window: "Agent", text: "Enter" },
  { at: "09:38:46", who: "c", kind: "click", summary: "Bấm nút Nói chuyện", x: 398, y: 532, window: "Agent" },
  { at: "09:39:30", who: "c", command: "bun test src/chat", output: "10 test đạt, 2 lỗi\n  lỗi: Enter gửi tin khi bộ gõ tiếng Việt chưa xong\n" },
  { at: "09:40:27", who: "b", kind: "scroll", summary: "Cuộn AppShell.tsx trong trình soạn thảo", x: 420, y: 268, window: "AppShell.tsx", text: "down" },
  { at: "09:40:52", who: "c", kind: "type_text", summary: "Sửa dòng 4 của Composer.tsx", x: 560, y: 206, window: "Composer.tsx", text: "if (event.isComposing) return;" },
  {
    at: "09:41:15",
    who: "c",
    command: "bun test src/chat",
    output: "Đang chạy, 9 trên 12 test đã đạt\n",
    running: true,
    followup: ["10 trên 12 test đã đạt\n", "11 trên 12 test đã đạt\n", "12 trên 12 test đã đạt\n"],
  },
];

const seconds = (at: string): number =>
  at.split(":").reduce((total, part) => total * 60 + Number(part), 0);

const escapeXml = (text: string): string =>
  text.replace(/[<>&]/g, (char) => (char === "<" ? "&lt;" : char === ">" ? "&gt;" : "&amp;"));

function svgText(title: string, width: number, height: number): string {
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${width} ${height}" width="${width}" height="${height}"><rect width="100%" height="100%" fill="#f4f4f1"/><rect width="100%" height="40" fill="#2f3437"/><text x="16" y="26" fill="#fff" font-family="sans-serif" font-size="14">${escapeXml(title)}</text><rect x="16" y="56" width="140" height="${height - 72}" fill="#e3e3de"/><rect x="172" y="${height - 72}" width="${width - 188}" height="56" fill="#fff" stroke="#c9c9c2"/></svg>`;
}

/** A small picture standing in for a screen. */
export function svgBytes(title: string, width: number, height: number): Uint8Array {
  return new TextEncoder().encode(svgText(title, width, height));
}

export class Machines {
  readonly machines = new Map<string, Machine>();
  readonly activity: { vmId: string; data: VmActivity }[] = [];
  readonly execs = new Map<string, Exec>();
  /** Who holds each screen; the agent when absent. */
  readonly holders = new Map<string, VmDisplayHolder>();
  private readonly samples = new Map<string, VmMetricSample[]>();
  private readonly watched = new Set<string>();
  private measured = 0;

  constructor(private readonly store: Store) {}

  add(machine: Omit<Machine, "updatedMs">): Machine {
    const added = { ...machine, updatedMs: this.store.now() };
    this.machines.set(added.vmId, added);
    return added;
  }

  find(vmId: string): Machine {
    const machine = this.machines.get(vmId);
    if (!machine) fail("not_found", "Không tìm thấy máy ảo.");
    return machine;
  }

  /** The screen a `vm.display.*` call means: each session in the shared machine has its own. */
  screen({ vm_id, session_id }: MethodTypes["vm.display.status"]["params"]): VmDisplayStatus {
    const machine = this.find(vm_id);
    if (vm_id !== SHARED_NAME) return this.display(machine);
    if (session_id === undefined) {
      invalid("session_id", "Mỗi phiên trong máy ảo dùng chung có một màn hình riêng; hãy chọn phiên.");
    }
    if (this.hasWorker(session_id)) return this.display(machine, session_id);
    const session = this.store.sessions.get(session_id)?.session;
    if (!session) fail("not_found", "Không tìm thấy phiên.");
    if (session.execution !== "vm") {
      invalid("session_id", "Phiên này không chạy trong máy ảo dùng chung.");
    }
    return this.display(machine, session_id);
  }

  /** Whether the session belongs to a worker placed in the shared machine. */
  private hasWorker(sessionId: string): boolean {
    return [...this.store.plans.values()].some(({ tasks }) =>
      tasks.some(({ workers }) =>
        workers.some(({ session_id, place }) => session_id === sessionId && place.type === "vm"),
      ),
    );
  }

  private display(machine: Machine, sessionId?: string): VmDisplayStatus {
    return {
      vm_id: machine.vmId,
      ...(sessionId !== undefined && { session_id: sessionId }),
      guest_connected: machine.running,
      viewer_connected: false,
      holder: this.holders.get(`${machine.vmId}|${sessionId ?? ""}`) ?? "agent",
    };
  }

  record(vmId: string, fields: Omit<VmActivity, "activity_id">): VmActivity {
    const data = { ...fields, activity_id: this.store.id("act") };
    this.activity.push({ vmId, data });
    return data;
  }

  status(machine: Machine): VmStatus {
    const running = machine.running;
    return {
      vm_id: machine.vmId,
      name: machine.title,
      state: running ? "running" : "stopped",
      cpus: machine.cpus,
      memory_mib: machine.memoryMib,
      disk_gib: machine.diskGib,
      ...(running && {
        pid: 4200,
        cpu_percent_x100: 6400,
        ram_bytes: Math.round(machine.memoryMib * 0.64) * 1024 * 1024,
      }),
      scratch_used_bytes: Math.round(machine.diskUsedGib * GIB),
      network: "default",
      root: true,
      conflicts: [],
      features: [
        { name: "display", supported: true, active: running },
        { name: "gui_tools", supported: true, active: running },
      ],
    };
  }

  sample(vmId: string, atMs: number, index: number): VmMetricSample {
    const at = index % CPU.length;
    const host = vmId === HOST_ID;
    const machine = host ? undefined : this.find(vmId);
    const total = (machine?.memoryMib ?? 32_768) * 1024 * 1024;
    const scale = host ? 0.3 : 1;
    return {
      at_ms: atMs,
      cpu_ratio: ((CPU[at] as number) * scale) / 100,
      memory_used_bytes: Math.round((total * (MEMORY[at] as number)) / 100),
      memory_total_bytes: total,
      network_received_bytes_per_s: (NETWORK[at] as number) * 10_240,
      network_sent_bytes_per_s: (NETWORK[at] as number) * 3_072,
      disk_used_bytes: Math.round((machine?.diskUsedGib ?? 402) * GIB),
      disk_total_bytes: (machine?.diskGib ?? 512) * GIB,
    };
  }

  /** Recent samples; from the first call on, a new one every two seconds. */
  measure(host: MockHost, vmId: string): VmMetricSample[] {
    const running = vmId === HOST_ID || this.find(vmId).running;
    if (!running) return [];
    const known = this.samples.get(vmId);
    if (known) return known;
    const now = this.store.now();
    const history = CPU.map((_, index) =>
      this.sample(vmId, now - (CPU.length - 1 - index) * SAMPLE_MS, index),
    );
    this.samples.set(vmId, history);
    const tick = () => {
      if (this.samples.get(vmId) !== history) return;
      const sample = this.sample(vmId, this.store.now(), this.measured++);
      history.push(sample);
      if (history.length > KEPT_SAMPLES) history.shift();
      host.bus.publish(`vm:${vmId}`, { type: "vm.measured", data: sample });
      host.clock.schedule(SAMPLE_MS, tick);
    };
    host.clock.schedule(SAMPLE_MS, tick);
    return history;
  }

  forgetMeasurements(vmId: string): void {
    this.samples.delete(vmId);
  }

  /** Once a screen looks at the timeline of a running machine, a few more actions happen. */
  watch(host: MockHost, vmId: string): void {
    if (vmId === HOST_ID || this.watched.has(vmId) || !this.find(vmId).running) return;
    const repeat = this.activity.filter(
      (entry) => entry.vmId === vmId && entry.data.kind !== "command",
    );
    if (repeat.length === 0) return;
    this.watched.add(vmId);
    let left = LIVE_ACTIONS;
    const act = () => {
      if (!this.machines.get(vmId)?.running) return;
      const seen = (repeat[left % repeat.length] as (typeof repeat)[0]).data;
      const data = this.record(vmId, { ...seen, at_ms: this.store.now() });
      host.bus.publish(`vm:${vmId}`, { type: "vm.activity_added", data });
      if (--left > 0) host.clock.schedule(ACTION_MS, act);
    };
    host.clock.schedule(ACTION_MS, act);
  }

  changed(host: MockHost, machine: Machine): VmStatus {
    machine.updatedMs = this.store.now();
    const data = this.status(machine);
    host.bus.publish("vms", { type: "vm.updated", data });
    host.bus.publish(`vm:${machine.vmId}`, { type: "vm.updated", data });
    return data;
  }

  /** Schedules the output chunks a running command still prints, one every second. */
  print(store: Store, entry: Exec): void {
    if (entry.followup.length === 0 || entry.exec.state !== "running") return;
    entry.timer = store.clock.schedule(PRINT_MS, () => {
      if (entry.exec.state !== "running") return;
      const next = entry.followup.shift();
      if (next === undefined) return;
      entry.output += next;
      store.bus.publish(`vm:${entry.vmId}`, {
        type: "exec.output_added",
        data: { exec_id: entry.exec.exec_id, text: next },
      });
      this.print(store, entry);
    });
  }

  end(host: MockHost, entry: Exec, exitCode?: number): void {
    entry.timer?.();
    delete entry.timer;
    entry.followup.length = 0;
    entry.exec.state = "exited";
    entry.exec.stdin_open = false;
    if (exitCode !== undefined) entry.exec.exit_code = exitCode;
    host.bus.publish(`vm:${entry.vmId}`, { type: "exec.updated", data: entry.exec });
  }
}

const worlds = new WeakMap<Store, Machines>();

export function machinesOf(store: Store): Machines {
  let world = worlds.get(store);
  if (!world) worlds.set(store, (world = new Machines(store)));
  return world;
}

/** Records a command an agent ran on the host or in a session VM. */
export function recordCommand(
  store: Store,
  vmId: string,
  input: {
    sessionId: string;
    worker?: string;
    command: string;
    ok: boolean;
    exitCode?: number;
    toolCallId?: string;
    cwd?: string;
  },
): VmActivity {
  const world = machinesOf(store);
  if (vmId !== HOST_ID) world.find(vmId);
  return world.record(vmId, {
    at_ms: store.now(),
    kind: "command",
    session_id: input.sessionId,
    ...(input.worker !== undefined && { worker: input.worker }),
    summary: input.command,
    text: input.command,
    ...(input.ok !== undefined && { ok: input.ok }),
    ...(input.exitCode !== undefined && { exit_code: input.exitCode }),
    ...(input.toolCallId !== undefined && { tool_call_id: input.toolCallId }),
  });
}

export function seedMachines(store: Store): void {
  const world = machinesOf(store);
  world.add({ vmId: "Máy ảo 1", title: "Máy ảo 1", workspaceId: MOCK_WORKSPACE_ID, running: true, cpus: 4, memoryMib: 8192, diskGib: 32, diskUsedGib: 11.4 });
  world.add({ vmId: "Máy ảo 2", title: "Máy ảo 2", running: false, cpus: 2, memoryMib: 4096, diskGib: 32, diskUsedGib: 3.1 });
  world.add({ vmId: SHARED_NAME, title: "Máy ảo dùng chung", running: true, cpus: 2, memoryMib: 4096, diskGib: 32, diskUsedGib: 3 });
  const last = seconds((SAMPLES.at(-1) as Sample).at);
  for (const sample of SAMPLES) {
    const worker = WORKERS[sample.who];
    const at = store.now() - (last - seconds(sample.at)) * 1000 - 1000;
    const common = { at_ms: at, session_id: worker.session, worker: worker.name };
    if ("command" in sample) {
      const exec: VmExec = {
        exec_id: store.id("exe"),
        session_id: worker.session,
        command: sample.command,
        cwd_guest: "/work",
        started_ms: at,
        state: sample.running ? "running" : "exited",
        stdin_open: sample.running === true,
        detached: false,
        ...(!sample.running && { exit_code: 0 }),
      };
      const entry: Exec = {
        vmId: worker.vm,
        exec,
        output: sample.output,
        followup: sample.running ? [...(sample.followup ?? [])] : [],
      };
      world.execs.set(exec.exec_id, entry);
      world.print(store, entry);
      world.record(worker.vm, {
        ...common,
        kind: "command",
        summary: sample.command,
        text: sample.command,
        exec_id: exec.exec_id,
        ...(!sample.running && { ok: true, exit_code: 0 }),
      });
    } else {
      const frame = svgBytes(sample.window, SCREEN.width, SCREEN.height);
      world.record(worker.vm, {
        ...common,
        kind: sample.kind,
        summary: sample.summary,
        x: sample.x,
        y: sample.y,
        screen_width: SCREEN.width,
        screen_height: SCREEN.height,
        frame: store.putBlob(frame, false, "image/svg+xml"),
        ok: true,
        ...(sample.text !== undefined && { text: sample.text }),
      });
    }
  }
}

function execOf(world: Machines, { vm_id, exec_id }: MethodTypes["vm.exec.cancel"]["params"]): Exec {
  const entry = world.execs.get(exec_id);
  if (entry && entry.vmId === vm_id) return entry;
  if (vm_id === HOST_ID || vm_id === SHARED_NAME || world.machines.get(vm_id)?.standalone) {
    fail(
      "unsupported",
      vm_id === SHARED_NAME
        ? "Lệnh, tiến trình và terminal trong máy ảo dùng chung thuộc về từng phiên; hãy dùng mã phiên."
        : "Máy ảo này chưa hỗ trợ thao tác đó; hãy dùng máy ảo của một phiên.",
      { field: "vm_id" },
    );
  }
  fail("not_found", "Không tìm thấy lệnh.");
}

export const vmHandlers = {
  "vm.list": (params, { host }) => {
    const world = machinesOf(host.store);
    const guests = [...host.store.sessions.values()].filter(({ session }) => session.execution === "vm");
    const inWorkspace = (machine: Machine) =>
      machine.vmId === SHARED_NAME
        ? guests.some(({ session }) => session.workspace_id === params.workspace_id)
        : machine.workspaceId === params.workspace_id;
    const matches = [...world.machines.values()].filter(
      (machine) => !params.workspace_id || inWorkspace(machine),
    );
    const page = newestFirst(matches, (machine) => [machine.updatedMs, machine.vmId], params);
    return {
      items: page.items.map((machine) => ({
        title: machine.title,
        updated_ms: machine.updatedMs,
        vm: world.status(machine),
      })),
      ...(page.next_cursor !== undefined && { next_cursor: page.next_cursor }),
      host: { os: "Windows 11", cpus: 16, memory_mib: 32_768, disk_gib: 512 },
      watermark: host.bus.watermark("vms"),
    };
  },
  "vm.status": ({ vm_id }, { host }) => {
    if (vm_id === HOST_ID) {
      fail("unsupported", "Máy của hệ thống không có trạng thái máy ảo; hãy xem số liệu hoặc nhật ký hoạt động.");
    }
    const world = machinesOf(host.store);
    return { vm: world.status(world.find(vm_id)), watermark: host.bus.watermark(`vm:${vm_id}`) };
  },
  "vm.create": ({ name, vcpus, memory_mib, disk_gib }, { host }) => {
    const world = machinesOf(host.store);
    const title = name.trim();
    if (!title || title === HOST_ID) invalid("name", "Tên máy không hợp lệ.");
    if (world.machines.has(title)) {
      fail("already_exists", "Đã có máy cùng tên.");
    }
    checkMachineSizes(vcpus, memory_mib, disk_gib);
    const machine = world.add({
      vmId: title,
      title,
      standalone: true,
      running: false,
      cpus: vcpus,
      memoryMib: memory_mib,
      diskGib: disk_gib,
      diskUsedGib: 0,
    });
    return world.changed(host, machine);
  },
  "vm.start": ({ vm_id }, { host }) => {
    const world = machinesOf(host.store);
    const machine = world.find(vm_id);
    if (machine.running) fail("invalid_state", "Máy đang chạy.", { state: "running" });
    machine.running = true;
    return world.changed(host, machine);
  },
  "vm.stop": ({ vm_id }, { host }) => {
    const world = machinesOf(host.store);
    const machine = world.find(vm_id);
    if (!machine.running) fail("invalid_state", "Máy đã tắt.", { state: "stopped" });
    machine.running = false;
    for (const entry of world.execs.values()) {
      if (entry.vmId === vm_id && entry.exec.state === "running") world.end(host, entry);
    }
    world.forgetMeasurements(vm_id);
    return world.changed(host, machine);
  },
  "vm.resize": ({ vm_id, vcpu, ram_mib }, { host }) => {
    const world = machinesOf(host.store);
    const machine = world.find(vm_id);
    checkMachineSizes(vcpu, ram_mib);
    if (machine.running) {
      fail("invalid_state", "Hãy dừng máy trước khi đổi số nhân hoặc RAM.", { state: "running" });
    }
    machine.cpus = vcpu;
    machine.memoryMib = ram_mib;
    return world.changed(host, machine);
  },
  "vm.resource.get": ({ vm_id }, { host }) => {
    const world = machinesOf(host.store);
    const machine = world.find(vm_id);
    return {
      vm_id,
      running: machine.running,
      ...(machine.running && { online_vcpu: machine.cpus }),
      max_vcpu: machine.cpus,
      mem_target_mib: machine.memoryMib,
      mem_min_mib: machine.memoryMib,
      mem_capacity_mib: machine.memoryMib,
      autoscale_cpu: true,
      autoscale_memory: true,
    };
  },
  "vm.delete": ({ vm_id }, { host }) => {
    const world = machinesOf(host.store);
    world.find(vm_id);
    if (vm_id === SHARED_NAME) fail("unsupported", "Máy ảo dùng chung không xóa được.");
    world.machines.delete(vm_id);
    world.forgetMeasurements(vm_id);
    host.bus.publish("vms", { type: "vm.deleted", data: { vm_id } });
    return {};
  },
  "vm.metrics.get": ({ vm_id = HOST_ID }, { host }) => ({
    samples: machinesOf(host.store).measure(host, vm_id),
    watermark: host.bus.watermark(`vm:${vm_id}`),
  }),
  "vm.activity.list": (params, { host }) => {
    const world = machinesOf(host.store);
    if (params.vm_id !== HOST_ID) world.find(params.vm_id);
    const matches = world.activity
      .filter((entry) => entry.vmId === params.vm_id)
      .map((entry) => entry.data)
      .filter(
        (entry) =>
          (!params.session_id || entry.session_id === params.session_id) &&
          (!params.category || (entry.kind === "command") === (params.category === "command")),
      );
    const page = newestFirst(matches, (entry) => [entry.at_ms, entry.activity_id], params);
    const watermark = host.bus.watermark(`vm:${params.vm_id}`);
    world.watch(host, params.vm_id);
    return { ...page, watermark };
  },
  "vm.exec.list": ({ vm_id }, { host }) => {
    const world = machinesOf(host.store);
    if (vm_id !== HOST_ID) world.find(vm_id);
    return {
      items: [...world.execs.values()]
        .filter((entry) => entry.vmId === vm_id)
        .map((entry) => entry.exec),
      watermark: host.bus.watermark(`vm:${vm_id}`),
    };
  },
  "vm.exec.output": (params, { host }) => {
    const { exec, output } = execOf(machinesOf(host.store), params);
    const bytes = new TextEncoder().encode(output);
    let from = Math.max(0, bytes.length - Math.min(params.max_bytes ?? 65_536, 131_072));
    // Start between characters.
    while (from < bytes.length && ((bytes[from] as number) & 0xc0) === 0x80) from++;
    return {
      output: { text: new TextDecoder().decode(bytes.subarray(from)), truncated: from > 0 },
      state: exec.state,
      ...(exec.exit_code !== undefined && { exit_code: exec.exit_code }),
      watermark: host.bus.watermark(`vm:${params.vm_id}`),
    };
  },
  "vm.exec.cancel": (params, { host }) => {
    const world = machinesOf(host.store);
    const entry = execOf(world, params);
    const cancelled = entry.exec.state === "running";
    if (cancelled) world.end(host, entry);
    return { cancelled };
  },
  // The mock has no picture to stream, so only the state and the errors are here.
  "vm.display.status": (params, { host }) => machinesOf(host.store).screen(params),
  "vm.display.open": (params, { host }) => {
    const screen = machinesOf(host.store).screen(params);
    if (!screen.guest_connected) fail("invalid_state", "Máy đang tắt.", { state: "stopped" });
    fail("unsupported", "Host giả không có hình trực tiếp.");
  },
  "vm.display.close": (params, { host }) => {
    machinesOf(host.store).screen(params);
    return {};
  },
  "vm.display.lease": ({ holder, ...params }, { host }) => {
    const world = machinesOf(host.store);
    world.screen(params);
    world.holders.set(`${params.vm_id}|${params.session_id ?? ""}`, holder);
    const data = world.screen(params);
    host.bus.publish(`vm:${params.vm_id}`, { type: "display.updated", data });
    return data;
  },
} satisfies Handlers;
