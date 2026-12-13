// Chuỗi hiển thị cho bảng điều khiển máy ảo (G6 đợt V3).
// Đặt tại đây để lượt tích hợp sau chuyển vào i18n/vi.ts theo quy ước chung.
export const vmText = {
  tab: "Máy ảo",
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
  resize: "Đổi tài nguyên (dừng rồi boot lại)",
  vcpu: "vCPU",
  ramGib: "RAM (GiB)",
  applyResize: "Áp dụng",
  applyNetwork: "Đổi mạng (boot lại)",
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
} as const;

export type VmStateLabel = keyof typeof vmText;
