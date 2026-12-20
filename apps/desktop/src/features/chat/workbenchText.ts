// Chuỗi tiếng Việt cho giao diện Bàn làm việc phiên (Màn hình VM trực tiếp +
// Thông số Mục tiêu/Todo/Spec + Thanh cấu hình máy ảo phía dưới).
// Toàn bộ văn bản hiển thị trong JSX của workbench nằm tại đây để vượt qua
// kiểm tra i18n (apps/desktop/src/i18n/i18n.test.ts).

export const workbenchText = {
  layoutGroupLabel: "Chế độ hiển thị phiên",
  layoutWorkbench: "Bàn làm việc VM",
  layoutChat: "Hội thoại",

  // Left stage tabs
  stageTabsLabel: "Khung theo dõi máy ảo",
  stageDisplay: "Màn hình trực tiếp",
  stageChat: "Hội thoại",
  stageExec: "Lệnh & Tiến trình",
  stageTerminal: "Terminal",
  stageSync: "Tệp đồng bộ",

  // Left monitor toolbar & empty states
  monitorTitle: "Màn hình máy ảo trực tiếp",
  monitorStatusIdle: "Chưa kết nối màn hình",
  monitorOpenCta: "Mở màn hình trực tiếp",
  monitorSwitchChat: "Xem hội thoại",
  monitorSwitchExec: "Xem lệnh đang chạy",
  monitorSwitchTerminal: "Mở Terminal",
  monitorOpenVmSidebar: "Tạo phiên trong Máy ảo",
  monitorHostTitle: "Phiên này đang chạy trên host (chưa gắn máy ảo)",
  monitorHostDesc:
    "Tạo phiên mới ở chế độ Máy ảo từ thanh bên Máy ảo để xem màn hình trực tiếp, chạy lệnh cô lập và điều khiển GUI trong guest.",
  monitorRunningStandbyTitle: "Máy ảo đang sẵn sàng hiển thị trực tiếp",
  monitorRunningStandbyDesc:
    "Mở màn hình noVNC để quan sát trực tiếp thao tác của agent trong guest hoặc giành quyền điều khiển khi cần.",
  monitorStoppedTitle: "Máy ảo đang dừng",
  monitorStoppedDesc:
    "Máy ảo sẽ tự khởi động lại khi agent chạy lệnh kế tiếp. Bạn vẫn có thể xem hội thoại hoặc tệp đồng bộ.",
  monitorCreatingTitle: "Đang khởi tạo máy ảo…",
  monitorCreatingDesc:
    "Hệ thống đang khởi động OpenVMM và kết nối daemon guest. Màn hình trực tiếp sẽ sẵn sàng ngay khi máy ảo chạy.",
  monitorErrorTitle: "Máy ảo đang gặp lỗi",
  monitorLeaseAgent: "Agent đang giữ quyền điều khiển",
  monitorLeaseHuman: "Bạn đang giữ quyền điều khiển",
  monitorLiveActivityPrefix: "Hoạt động hiện tại",
  monitorNoActivity: "Đang chờ yêu cầu hoặc lượt chạy kế tiếp.",
  monitorPendingPermission: (count: number) =>
    count === 1
      ? "Có 1 yêu cầu cấp quyền đang chờ bạn xác nhận"
      : `Có ${count} yêu cầu cấp quyền đang chờ bạn xác nhận`,
  monitorReviewPermission: "Xem để duyệt",
  monitorViewChat: "Mở hội thoại",

  // Right pane header & tabs
  rightAriaLabel: "Thông số phiên, mục tiêu, todo và spec",
  goalTitle: "Mục tiêu",
  goalEmpty: "Chưa có mục tiêu — gửi yêu cầu đầu tiên để bắt đầu phiên.",
  goalFilesAttached: (count: number) => `+${count} tệp đính kèm`,
  goalExpand: "Xem đầy đủ",
  goalCollapse: "Thu gọn",

  // Workflow phases (mirrors crates/agent/src/workflow.rs TaskPhase)
  workflowTitle: "Tiến độ phân tích",
  workflowPhases: {
    orient: "Định hướng",
    matrix: "Spec",
    reproduce: "Tái hiện",
    implement: "Triển khai",
    verify: "Kiểm chứng",
    review: "Review",
    done: "Hoàn tất",
  },
  kpiSpec: "Spec đạt",
  kpiTodo: "Việc xong",
  kpiChecks: "Kiểm chứng",
  kpiChanged: "Tệp sửa",
  kpiStaleBadge: (count: number) => `${count} chưa kiểm chứng lại`,

  // Right sub-tabs
  rightTabsLabel: "Nhóm thông số phiên",
  rightTabOverview: "Tổng quan",
  rightTabSpec: "Spec",
  rightTabChecks: "Việc & Kiểm chứng",
  rightTabMetrics: "Thông số",

  // Todo / Checklist
  todoSectionTitle: "Danh sách việc (Todo)",
  todoEmpty: "Agent chưa lập danh sách việc.",
  todoProgress: (done: number, total: number) => `${done} / ${total} hoàn thành`,
  todoStatus: {
    pending: "Chờ",
    in_progress: "Đang làm",
    completed: "Xong",
    blocked: "Bị chặn",
    cancelled: "Đã hủy",
  },
  todoCovers: "Phủ spec:",
  todoBlockedReason: "Lý do chặn:",

  // Autonomous Spec Matrix & Planning Spec
  specSectionTitle: "Spec & Yêu cầu kiểm chứng",
  specEmpty:
    "Chưa có bảng Spec. Trong chế độ Autonomous, agent gọi spec_write để ghi các hàng S1.. kèm kết quả kỳ vọng và lệnh kiểm chứng; trong chế độ Spec, tài liệu spec sẽ xuất hiện tại đây.",
  specCoverage: (covered: number, total: number) => `${covered}/${total} đạt kiểm chứng`,
  specOpenCount: (count: number) => `${count} đang mở`,
  specAllClosed: "Không còn hàng mở",
  specTruncatedNote:
    "Một số hàng spec dài bị cắt bớt trong luồng sự kiện xem trước (tối đa 400 ký tự mỗi lệnh gọi). Bộ đếm đạt/mở vẫn lấy chính xác từ phản hồi của hệ thống.",
  specRefLabel: "Trích yêu cầu",
  specExpectedLabel: "Kỳ vọng",
  specProbeLabel: "Lệnh kiểm chứng",
  specExemptionLabel: "Miễn trừ",
  specReasonLabel: "Lý do",
  specRowKinds: {
    spec: "Spec",
    falsy: "Falsy",
    whitespace: "Khoảng trắng",
    namespace: "Namespace",
    error: "Lỗi",
    api: "API",
    entry: "Entry",
    unsupported: "Không hỗ trợ",
    interaction: "Tương tác",
    regression: "Hồi quy",
  },
  plansSectionTitle: "Kế hoạch đề xuất",

  // Scratchpad
  scratchpadTitle: "Ghi chú phân tích (Scratchpad)",
  scratchpadTruncated: "Nội dung ghi chú đang hiển thị phần đầu (xem trước 400 ký tự).",

  // Verification checks
  checksSectionTitle: "Kiểm chứng gần nhất",
  checksEmpty: "Chưa có lệnh kiểm chứng (run_probe / run_tests / run_command) nào.",
  checkStatus: {
    pass: "ĐẠT",
    fail: "LỖI",
    masked: "BỊ CHE",
    running: "ĐANG CHẠY",
    cancelled: "ĐÃ HỦY",
  },
  checkExitCode: (code: number) => `mã ${code}`,
  checkMaskedHint: "Lệnh có pipe/mask nên không tính là bằng chứng xanh.",

  // Review & Submit
  reviewSectionTitle: "Đánh giá độc lập (Review)",
  reviewRev: (rev: number) => `Vòng #${rev}`,
  reviewVerdicts: {
    ready: "Sẵn sàng",
    "fix-first": "Cần sửa trước",
    invalid: "Không hợp lệ",
  },
  reviewFindings: (count: number) => `${count} phát hiện`,
  reviewDropped: (count: number) => `${count} bị lọc`,
  reviewPreExisting: (count: number) => `${count} có sẵn`,
  reviewTimeout: "Quá thời gian",
  reviewOpenRaw: "Mở báo cáo đầy đủ",
  submitSectionTitle: "Bản ghi hoàn tất (Submit)",
  submitAccepted: "Đã chấp nhận",
  submitRejected: "Bị từ chối",
  submitPending: "Đang xác thực",
  submitCounts: (verified: number, unverified: number, specSilent: number, blocked: number) =>
    `${verified} đã kiểm chứng · ${unverified} chưa kiểm chứng · ${specSilent} ngoài spec · ${blocked} bị chặn`,

  // Changed & stale files
  changedFilesTitle: "Tệp thay đổi trong phiên",
  changedFilesEmpty: "Chưa có tệp nào được chỉnh sửa trong phiên.",
  staleFilesWarning: (count: number) =>
    `${count} tệp đã sửa sau lần kiểm chứng đạt gần nhất — cần chạy lại kiểm chứng trước khi hoàn tất.`,
  staleBadge: "Cần kiểm chứng lại",
  openReviewButton: "Mở màn hình duyệt diff",

  // Metrics tab
  metricsModelTitle: "Model & Định tuyến",
  metricsModelLabel: "Model hiện tại",
  metricsModeLabel: "Chế độ phiên",
  metricsTurnsLabel: "Số lượt chạy",
  metricsCallsLabel: "Lượt gọi API",
  metricsRoutingLabel: "Định tuyến gần nhất",
  metricsContextTitle: "Ngữ cảnh & Token",
  metricsContextMeter: "Mức dùng ngữ cảnh",
  metricsAutonomousBudget: (prepare: string, compact: string, hard: string) =>
    `Ngưỡng Autonomous: Chuẩn bị ${prepare} · Nén ${compact} · Trần ${hard}`,
  metricsLatestTokens: "Lần gọi gần nhất",
  metricsSessionTokens: "Tổng cộng toàn phiên",
  metricsInput: "Token vào",
  metricsOutput: "Token ra",
  metricsReasoning: "Suy luận",
  metricsCache: "Cache",
  metricsSubagentsTitle: "Subagent",
  metricsSubagentsEmpty: "Chưa có subagent nào được gọi.",
  metricsHooksTitle: "Hooks & Mốc khôi phục",
  metricsHooksCount: (hooks: number, rewinds: number) =>
    `${hooks} lượt chạy hook · ${rewinds} lần hoàn tác mốc`,

  // Bottom VM Configuration Dock
  vmBarAriaLabel: "Thông tin và cấu hình máy ảo",
  vmBarTitle: "Máy ảo",
  vmBarVcpuLabel: "vCPU",
  vmBarRamLabel: "RAM",
  vmBarHostRssLabel: "Host RSS",
  vmBarScratchLabel: "Scratch",
  vmBarWorkLabel: "work\\",
  vmBarNetworkLabel: "Mạng",
  vmBarRootLabel: "Root",
  vmBarGuiLabel: "GUI",
  vmBarAutoChip: "Auto",
  vmBarOn: "Bật",
  vmBarOff: "Tắt",
  vmBarGuiActive: "Đang bật",
  vmBarGuiReady: "Sẵn sàng",
  vmBarGuiOff: "Tắt",
  vmBarConflicts: (count: number) => `${count} xung đột`,
  vmBarExpand: "Cấu hình máy ảo",
  vmBarCollapse: "Thu gọn cấu hình",
  vmBarQuickImport: "Nhập tệp",
  vmBarQuickStop: "Dừng êm",
  vmBarNotCreatedShort: "Chạy trên host · chưa tạo máy ảo",
  vmBarKeepHost: "Giữ bản host",
  vmBarKeepGuest: "Giữ bản guest",
  vmBarConflictsHint:
    "Nhập thay đổi sẽ tạo ChangeSet để xem diff và hoàn tác trong mục Thay đổi.",
  vmDrawerColResources: "Tài nguyên trực tiếp (Hotplug)",
  vmDrawerColConfig: "Cấu hình khởi động & Điều khiển",
  vmDrawerColCapabilities: "Khả năng & Nhật ký OpenVMM",
} as const;
