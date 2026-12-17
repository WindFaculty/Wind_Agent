// Chuỗi hiển thị cho bảng điều khiển máy ảo (G6 đợt V3).
// Đặt tại đây để lượt tích hợp sau chuyển vào i18n/vi.ts theo quy ước chung.
function formatMib(mib: number): string {
  if (mib < 1024) return `${mib.toFixed(0)} MiB`;
  const gib = mib / 1024;
  return `${gib >= 100 ? gib.toFixed(0) : gib.toFixed(1)} GiB`;
}

export const vmText = {
  tab: "Máy ảo",
  overviewTab: "Tổng quan",
  title: "Máy ảo của phiên",
  notCreated:
    "Phiên này chưa có máy ảo. Tạo phiên mới và chọn thực thi trong Máy ảo để bắt đầu (máy ảo boot ở lần chạy lệnh đầu tiên).",
  creating: "Đang tạo",
  running: "Đang chạy",
  stopped: "Đã dừng",
  attaching: "Đang gắn lại",
  error: "Lỗi",
  not_created: "Chưa tạo",
  cpu: "CPU (OpenVMM)",
  ram: "RAM giữ bởi host",
  scratch: "Scratch (ext4)",
  work: "Thư mục chia sẻ work",
  preset: "Preset mạng",
  rootOn: "Root trong guest: bật",
  rootOff: "Root trong guest: tắt",
  stopGraceful: "Dừng êm",
  kill: "Kill",
  importChanges: "Nhập thay đổi về workspace",
  exportChanges: "Xuất về work (chưa nhập)",
  deleteVm: "Xóa máy ảo",
  deleteDataToo: "Xóa cả dữ liệu phiên trong Root_Agent",
  confirmDelete: "Xóa hẳn dữ liệu của phiên trong Root_Agent? Hành động này không hoàn tác được.",
  confirm: "Xác nhận xóa",
  cancel: "Hủy",
  log: "Log OpenVMM",
  hideLog: "Ẩn log",
  resize: "Đổi cấu hình (khởi động lại máy ảo)",
  vcpu: "vCPU",
  vcpuMax: "vCPU tối đa",
  ramGib: "RAM (GiB)",
  ramMaxGib: "RAM tối đa (GiB)",
  ramMaxAuto: "Tự động",
  applyResize: "Áp dụng",
  applyNetwork: "Đổi mạng (boot lại)",
  liveResources: "Tài nguyên trực tiếp",
  liveVcpu: "vCPU đang bật / tối đa",
  liveVcpuValue: (online: number | undefined, max: number) =>
    online === undefined ? `— / ${max}` : `${online} / ${max}`,
  liveVcpuMinus: "Giảm vCPU",
  liveVcpuPlus: "Tăng vCPU",
  liveVcpuApply: "Đổi ngay",
  liveRam: "RAM khách (tổng / còn trống)",
  liveRamValue: (totalMib: number | undefined, availableMib: number | undefined) =>
    totalMib === undefined
      ? "—"
      : availableMib === undefined
        ? `${formatMib(totalMib)} / —`
        : `${formatMib(totalMib)} / ${formatMib(availableMib)}`,
  liveMemory: "RAM máy ảo (hiện tại / tối thiểu / tối đa)",
  liveMemoryValue: (currentMib: number, minMib: number, maxMib: number) =>
    `${formatMib(currentMib)} / ${formatMib(minMib)} / ${formatMib(maxMib)}`,
  liveMemoryPick: "Chọn RAM",
  liveMemoryPickValue: (mib: number) => formatMib(mib),
  liveMemoryApply: "Áp dụng RAM",
  liveRamNote: "Giảm RAM khi đang chạy cần kernel mới; hiện chỉ tăng được.",
  autoscaleCpu: "Tự co giãn vCPU",
  autoscaleManualHint: "Đổi số vCPU bằng tay sẽ tắt tự co giãn.",
  autoscaleMemory: "Tự co giãn RAM",
  autoscaleMemoryManualHint: "Đổi RAM bằng tay sẽ tắt tự co giãn RAM.",
  resourcesFailed: "Không đọc được tài nguyên máy ảo",
  presetDefault: "Internet mở, chặn LAN",
  presetProxyOnly: "Chỉ qua proxy host",
  presetOffline: "Không có mạng ngoài",
  acting: "Đang thao tác…",
  failed: "Thao tác máy ảo thất bại",
  imported: (changed: number, deleted: number) =>
    `Đã nhập ${changed} tệp thay đổi, xóa ${deleted} tệp khỏi workspace.`,
  exported: (changed: number) => `Đã xuất về work: ${changed} mục thay đổi (git status).`,
  guest: "Guest",
  conflictsTitle: "Xung đột đồng bộ — chọn bản giữ lại",
  guestNote:
    "Agent có toàn quyền trong máy ảo; thay đổi chỉ về workspace thật khi bạn bấm Nhập. Khóa API không nằm trong máy ảo.",
  // Trường chọn khi tạo phiên
  executionHost: "Chạy trên host (sandbox hiện tại)",
  executionVm: "Chạy trong máy ảo (toàn quyền trong guest)",
  rootWorkload: "Bật root trong guest cho phiên này",
  rootWorkloadHint:
    "Cần gói nvx biến thể đã vá (tools/vm-patch). Root vẫn bị giam trong máy ảo.",
  scratchGib: "Scratch (GiB)",
  // G6 agent-vm · GUI desktop + template scratch GUI
  guiEnabled: "Bật GUI cho agent (desktop + điều khiển ứng dụng)",
  guiTemplateTitle: "Template GUI",
  guiTemplateMissing: "Chưa có",
  guiTemplateBuilding: (message: string) =>
    message ? `Đang build: ${message}` : "Đang build…",
  guiTemplateReady: (version: string, size: string) =>
    `Sẵn sàng (${version}, ${size})`,
  guiTemplateFailed: (reason: string) =>
    reason ? `Lỗi: ${reason}` : "Lỗi: build template GUI thất bại",
  guiTemplateBuild: "Build template GUI",
  guiTemplateConfirm:
    "Build template GUI sẽ tải khoảng vài chục MB (cua-driver) và cài khoảng 800 MB gói trong một máy ảo tạm (có thể mất vài phút). Tiếp tục?",
  guiTemplateConfirmYes: "Xác nhận build",
  guiTemplateConfirmNo: "Hủy",
  guiTemplateError: "Không đọc được trạng thái template GUI",
  guiSessionWarning:
    "Phiên vẫn chạy nhưng công cụ GUI sẽ không dùng được cho đến khi build template GUI.",
  // Khung bên "Máy ảo" ở thanh hoạt động: tạo và theo dõi agent.
  agentsLabel: "Agent trong máy ảo",
  createTitle: "Tạo agent trong máy ảo",
  createName: "Tên agent",
  createNamePlaceholder: "Để trống để đặt tên tự động",
  createTask: "Nhiệm vụ",
  createTaskPlaceholder:
    "Mô tả việc agent cần làm trong máy ảo. Để trống để chỉ mở phiên rồi nhập sau.",
  createSpec: "Cấu hình máy ảo",
  createSubmit: "Tạo agent",
  creating_: "Đang tạo agent…",
  createFailed:
    "Không tạo được agent trong máy ảo. Kiểm tra Windows Hypervisor Platform và gói nvx.",
  promptFailed: "Đã tạo phiên nhưng không gửi được nhiệm vụ.",
  listTitle: (count: number) => `Agent đang có (${count})`,
  listEmpty: "Chưa có agent nào chạy trong máy ảo ở workspace này.",
  listFailed: "Không tải được danh sách máy ảo.",
  refresh: "Làm mới",
  openSession: "Mở phiên",
  openVmPanel: "Bảng máy ảo",
  stopTurn: "Dừng lượt",
  agentUnknown: "Đang tải hoạt động…",
  agentIdle: "Chưa nhận nhiệm vụ",
  agentThinking: "Đang suy nghĩ",
  agentWriting: "Đang viết trả lời",
  agentTool: "Đang chạy công cụ",
  agentSubagent: "Sub-agent đang làm",
  agentWaiting: "Đang chờ bạn cấp quyền",
  agentDone: "Đã xong lượt",
  agentFailed: "Lượt lỗi",
  agentInterrupted: "Lượt bị dừng",
  todoProgress: (done: number, total: number) => `Việc: ${done}/${total}`,
  vmShort: (state: string) => `Máy ảo: ${state}`,
  // G6 D2 · Màn hình trực tiếp (reverse VNC → WebSocket loopback → noVNC)
  displayTitle: "Màn hình",
  displayOpen: "Mở màn hình",
  displayRetry: "Thử lại",
  displayClose: "Đóng",
  displayViewOnly: "Chỉ xem",
  displayControl: "Điều khiển",
  displayModeLabel: "Chế độ điều khiển màn hình",
  displayStarting: "Đang khởi động màn hình máy ảo…",
  displayStartingNote:
    "Lần đầu mở màn hình, máy ảo cài gói đồ họa (xvfb, openbox, x11vnc) nên có thể mất khoảng 1–2 phút.",
  displayConnected: "Đã kết nối màn hình máy ảo",
  displayDisconnected: "Mất kết nối màn hình — đang tự thử lại…",
  displayError: "Lỗi màn hình máy ảo",
  displayFailed: "Không mở được màn hình máy ảo",
  displayGuestConnected: "Máy ảo đã nối vào relay màn hình",
  displayHint:
    "Màn hình cần phiên máy ảo bật root trong guest. Có thể chuyển giữa Chỉ xem và Điều khiển; nút Đóng sẽ tắt màn hình.",
  displayViewerLabel: "Màn hình máy ảo",
  // G6 agent-vm · Khả năng/giới hạn của máy ảo
  featuresTitle: "Khả năng máy ảo",
  featureStatusActive: "Đang dùng",
  featureStatusReady: "Sẵn sàng",
  featureStatusUnsupported: "Không hỗ trợ",
  featureNames: {
    guestd: "Daemon guest",
    concurrent_exec: "Chạy lệnh đồng thời",
    memory_grow: "Tăng RAM khi đang chạy",
    memory_shrink: "Giảm RAM khi đang chạy",
    cpu_hotplug: "Cắm nóng vCPU",
    display: "Màn hình trực tiếp",
    gui_tools: "Công cụ GUI cho agent",
    vsock: "Kênh virtio-vsock",
    root: "Root trong guest",
  },
  // G6 agent-vm · Dọn máy ảo mồ côi
  orphansTitle: "Máy ảo mồ côi",
  orphansScan: "Quét máy ảo mồ côi",
  orphansScanning: "Đang quét…",
  orphansEmpty: "Không tìm thấy máy ảo mồ côi nào.",
  orphansFailed: "Không quét được máy ảo mồ côi",
  orphansDryNote: "Quét chỉ liệt kê; chưa xóa gì cho tới khi bạn xác nhận Dọn.",
  orphansTableKind: "Loại",
  orphansTableSession: "Phiên",
  orphansTablePath: "Đường dẫn",
  orphansTableBytes: "Dung lượng",
  orphansTableReason: "Lý do",
  orphansTableCleaned: "Đã dọn",
  orphansNone: "—",
  orphanKindProcess: "Tiến trình",
  orphanKindSessionDir: "Thư mục phiên",
  orphanKindTempDir: "Thư mục tạm",
  orphansClean: "Dọn",
  orphansConfirmTitle: "Xác nhận dọn máy ảo mồ côi",
  orphansConfirmNote: "Các mục sau sẽ bị dừng/xóa:",
  orphansConfirmApply: "Xác nhận dọn",
  orphansConfirmCancel: "Hủy",
  orphansConfirmProcess: (sessionId: string, pid: number) =>
    `Tiến trình OpenVMM của phiên ${sessionId} (pid ${pid})`,
  orphansConfirmPath: (path: string) => `Thư mục ${path}`,
  orphansCleaned: (count: number, freed: string) =>
    `Đã dọn ${count} mục, giải phóng ${freed}.`,
} as const;

export type VmStateLabel = keyof typeof vmText;
