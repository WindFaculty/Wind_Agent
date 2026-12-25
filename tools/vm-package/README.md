# Gói máy ảo đi kèm bộ cài

`SHA256SUMS` ghim các tệp của gói nvx mà bộ cài mang theo: OpenVMM, nhân Linux, hai initramfs, ảnh Ubuntu và giấy phép. Phần còn lại của gói (Azure Linux, `nvx.exe`…) ứng dụng không dùng nên không kèm.

## Dựng bộ cài

```powershell
$env:WINDAGENT_NVX_RUNTIME_ROOT = 'D:\duong\dan\toi\goi-nvx'   # thư mục có bin\openvmm.exe
bun run build
```

`bun run build` dựng `windagent-guest-runtime` và `windagent-guestd` cho Linux (cần `cargo-zigbuild` và `pip install ziglang`), rồi gom mọi tệp vào `apps/desktop/src-tauri/vm/`. Tệp nào khác mã băm đã ghim thì lệnh dừng.

## Trên máy người dùng

Bộ cài đặt gói vào thư mục `vm` cạnh ứng dụng. Lần đầu khởi động máy ảo, ứng dụng chép gói sang `<thư mục dữ liệu máy ảo>\runtime\app-<mã nội dung>`, vừa chép vừa kiểm mã băm. Máy ảo chạy từ bản chép vì nó còn chạy sau khi đóng ứng dụng; chạy thẳng từ thư mục cài thì lần cập nhật sau không thay được tệp. Bản chép của phiên bản trước được xóa khi không còn máy nào dùng. Mã nằm ở `crates/services/vm/manager/src/shipped.rs`.

Người dùng đặt thư mục gói riêng trong cài đặt thì ứng dụng dùng thư mục đó.

## Đổi gói

1. Tạo gói mới, xem `tools/vm-patch/README.md`.
2. Cập nhật mã băm trong `SHA256SUMS`.
3. Thử cập nhật ứng dụng khi máy ảo cũ còn chạy. Máy đó thuộc gói cũ nên bản mới không nối lại được và từ chối khởi động trùng (không tự tắt máy cũ để tránh mất việc đang dở); người dùng buộc dừng máy rồi mở lại để chạy bằng gói mới.
