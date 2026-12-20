// Chuỗi hiển thị của tab "Terminal" trong bảng điều khiển máy ảo.
export const vmTerminalText = {
  tab: "Terminal",
  title: "Terminal máy ảo",
  open: "Mở terminal",
  statusOpening: "Đang mở terminal…",
  statusOpen: "Đã kết nối terminal",
  statusExited: "Terminal đã thoát",
  statusError: "Lỗi terminal",
  close: "Đóng terminal",
  retry: "Thử lại",
  failed: "Không mở được terminal",
  hint:
    "Terminal chạy trong máy ảo, không đi qua đồng bộ tệp và không xuất hiện trong danh sách lệnh của agent. Máy ảo dùng chung luôn chạy root trong thư mục làm việc của phiên; phiên máy ảo cũ cần root và mạng Default.",
  screenLabel: "Màn hình terminal máy ảo",
  exitedNote: "Terminal đã thoát. Bạn có thể đóng và mở terminal mới.",
  exitedWithCode: (code: string) => `Terminal đã thoát với mã ${code}.`,
  writeFailed: "Không gửi được phím tới terminal",
} as const;
