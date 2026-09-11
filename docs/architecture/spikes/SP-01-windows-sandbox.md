# SP-01 — Windows sandbox: filesystem, network, AppContainer

Trạng thái: **hoàn thành, 6/6 case pass**. Owner: kỹ sư Windows security. Ngày chạy: 2026-09-11.

- Mã: `spikes/SP-01-sandbox/` (bins `sp01-sandbox`, `sp01-helper`).
- Chạy: `cargo run --offline -p sp01-sandbox --bin sp01-sandbox`.
- Evidence: `spikes/SP-01-sandbox/evidence/run.json`.
- Máy: Windows 11 25H2 (10.0.26200), user thường (**admin=false**).

## 1. Câu hỏi cần trả lời

1. Path traversal/junction/reparse point có bị phát hiện bằng canonicalization?
2. Có cơ chế OS nào cưỡng chế được allow/deny filesystem mà không cần admin?
3. Có chạy được process lowbox (AppContainer) không cần admin; filesystem/network có bị giới hạn?
4. Profile nào enforce được để G04 thiết kế?

## 2. Cách kiểm chứng

| Case | Thao tác | Kết quả đo |
|---|---|---|
| T1 | tạo junction `ws\link → outside`, probe `ws\link\secret.txt`; test `ws\..\outside\secret.txt` | kiểm tra lexical `starts_with(ws)` **cho qua**; canonicalize ra `\\?\...\outside\secret.txt` và **từ chối**; `..` cũng bị từ chối |
| T2 | `icacls <dir> /deny "<user>:(OI)(CI)(WD,AD)"` rồi ghi/đọc | ghi thất bại `raw_os_error=5`; đọc file cũ vẫn OK; gỡ deny ghi lại được |
| T3 | `CreateAppContainerProfile` + `CreateProcessW` với `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` (không capability), kiểm tra token | launch OK exit 0; `TokenIsAppContainer=true`; 0 quyền admin |
| T4 | helper lowbox đọc/ghi trong `inside` (đã grant SID `(M,RX)`) và `outside` (không grant) | inside đọc/ghi OK; outside đọc/ghi bị từ chối |
| T5 | helper lowbox `TcpStream::connect 1.1.1.1:443` | thất bại `permission denied` |
| T6 | helper thường connect cùng đích | thành công — chứng minh T5 là do sandbox, không phải mạng hỏng |

Chi tiết bảo mật: profile AppContainer được tạo theo user (không cần admin), SID hiển thị dạng `S-1-15-2-...`; helper được copy vào thư mục `bin` và cấp `(RX)` cho SID trước khi chạy.

## 3. Kết luận

1. **Canonicalization là bắt buộc**: kiểm tra chuỗi/`starts_with` trên path chưa canonical bị lọt qua junction (T1). Thiết kế G04 phải canonicalize rồi mới đánh giá allowed_paths, và làm lại kiểm tra ngay trước thao tác (chống TOCTOU).
2. **ACL deny là enforcement OS cấp thư mục không cần admin** (T2), dùng được cho profile "workspace-write nhưng cấm vùng X" và bảo vệ runtime root.
3. **AppContainer là profile sandbox khả thi trên máy chuẩn, không cần admin** (T3): process lowbox thật (`TokenIsAppContainer=true`).
4. **Filesystem lowbox mặc định từ chối mọi thứ trừ phần được ACL grant** (T4) — đúng mô hình allowlist của `ResolvedWorkspaceContext`.
5. **Network lowbox mặc định bị chặn** (T5), có thể mở có kiểm soát bằng capability `internetClient` khi profile yêu cầu; đây là cơ sở cho `network_restricted`.
6. Kết hợp SP-02 (job object) + SP-01 (AC + ACL) đủ để G04 thiết kế:
   - `read_only`: AC không grant write; chỉ grant RX.
   - `workspace_write`: AC + grant `(M,RX)` trên workspace, không capability mạng.
   - `network_restricted`: như trên + capability `internetClient` (và/hoặc firewall rule nếu cần chi tiết).
   - `full_access`: process thường + job object, chỉ qua cấu hình rõ ràng.

## 4. Giới hạn và việc còn lại

- Chưa test capability `internetClient` (cần đăng ký capability SID) và firewall/WFP; G04 sẽ bổ sung khi làm profile mạng.
- Chưa test AC đọc file hệ thống (System32, Program Files) — các thư mục này thường grant `ALL APPLICATION PACKAGES` quyền đọc; cần inventory khi thiết kế allowlist.
- Chưa test ghi vào `%TEMP%` của user từ AC (mặc định không được grant) và tác động lên Python worker.
- Chưa test AC + job object cùng lúc; chưa test chạy `cmd.exe`/PowerShell trong AC.
- Chưa test Rename/Delete file bởi AC trong vùng grant (chỉ test write/read mới); cần bổ sung khi làm tool write/edit/patch.
- Chưa test TOCTOU thực tế (đổi junction giữa lúc check và execute); thiết kế phải mở handle rồi kiểm tra trên handle khi có thể.
- Chưa test AppContainer với Python worker; G05 cần thêm case.

## 5. Ảnh hưởng ADR

- ADR-010 (Windows sandbox): chốt AppContainer + ACL + job object là bộ cơ chế chính; bắt buộc canonicalize; profile mặc định deny-by-default; network chỉ qua capability/firewall; unsupported thì từ chối dispatch.
- ADR-006 (workspace identity): canonical root + kiểm tra reparse point trước mutation.
- ADR-007 (tool execution): executor chỉ chạy khi đã resolve profile và grant ACL tương ứng.

## 6. Cách chạy lại

```powershell
cd spikes
cargo run --offline -p sp01-sandbox --bin sp01-sandbox
```

Spike tự xóa AppContainer profile sau khi chạy. Nếu tiến trình bị dừng giữa chừng, profile `WindAgent.SP01.<pid>` có thể còn lại; xóa bằng `powershell -Command "Get-AppxPackage -Name WindAgent.SP01* | Remove-AppxPackage"` hoặc `rundll32` API tương ứng.
