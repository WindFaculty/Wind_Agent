# Ứng phó sự cố — WA10 production

Trạng thái: **draft cho operator handoff**. Áp dụng cho beta breach, credential compromise,
mất toàn vẹn artifact và mọi sự cố chạm trust boundary. Runbook theo từng incident: xem
[recovery-runbook.md](recovery-runbook.md). Đối tượng: operator vận hành, không cần đọc code.

## 1. Phạm vi và phân loại

| Mức | Ví dụ | Hành động đầu tiên |
|---|---|---|
| SEV-1 | beta breach, credential lộ, effect ngoài không xác định | contain khẩn cấp, giữ bằng chứng |
| SEV-2 | upgrade/restore lỗi tại boundary, DB corrupt | cô lập, phục hồi từ backup verify |
| SEV-3 | router unreachable, low disk, artifact missing | degrade có kiểm soát, không nhận việc mới |

Bất biến: contain trước, điều tra sau; luôn giữ operation ledger và evidence; không sửa
artifact đã ký; không dùng secret **value** ở bất kỳ bước nào.

## 2. Beta breach / security incident

1. **Containment:** dừng beta channel và quarantine; cắt đường dispatch của beta.
2. **Stop beta:** beta không còn được chọn; xác nhận stable không bị chạm.
3. **Freeze promotions:** chặn mọi promote/activate mới cho tới khi có kết luận.
4. **Revoke credentials:** rotate credential beta và mọi credential nghi lộ.
5. **Preserve ledger + evidence:** không xóa operation ledger, candidate, promotion record hay log đã redact.
6. Chạy `wind doctor --json` và đính kèm support bundle đã redact vào hồ sơ sự cố.

Tiêu chí thành công: `RecoveryOutcome` cho `BETA_BREACH` có `resolved = true`,
`resumed = false`; credential đã rotate; promotion frozen; stable unaffected.

## 3. Quy trình thu hồi credential

1. Định danh credential theo **reference**, không bao giờ theo value: `env://<TÊN>`, `secret://<đường-dẫn>`.
2. Revoke/rotate tại nguồn authority; cập nhật reference nếu tên/đường dẫn đổi.
3. Re-resolve trong runtime từ reference; `CREDENTIAL_REVOKE` đặt `resumed = !credential_rotation_required`.
4. Xác nhận credential cũ không còn hoạt động; không suy quota/paid budget từ key/số dư cũ.
5. Kiểm tra doctor/bundle: credential phải là `[REDACTED]`, không có chuỗi dạng key (`sk-`, `Bearer `, `token=`).

**KHÔNG được làm:** không dán value vào ticket/chat/log; không xóa reference để "cho sạch";
không tuyên bố external process đã dừng chỉ vì đã revoke.

## 4. Escalation

| Cấp | Ai | Khi nào | Trách nhiệm |
|---|---|---|---|
| L1 | operator trực | mọi incident | phân loại, contain, thu evidence, mở hồ sơ |
| L2 | owner supervisor/storage | SEV-2, restore/upgrade | quyết định last-good/backup, reconcile |
| L3 | security owner | SEV-1 | quyết định freeze/revoke, kết luận breach |

Ghi thời điểm phát hiện, thời điểm contain, thời điểm khôi phục; không đóng incident khi
còn `resolved = false` hoặc còn `NOT_RUN`.

## 5. Thu bằng chứng (đã redact)

- `wind doctor --json` và **support bundle** từ `safe_diagnostics` (chỉ path/status code).
- Recovery run log: incident kind, `RecoveryContext`, `RecoveryOutcome`, timestamps.
- Đếm `redactions` phải khớp; bundle không chứa secret, không chứa hidden grader.
- Lưu dưới `artifacts/evidence/target-v1/WA10/<run-id>/`; manifest ghi commit/dirty,
  OS/toolchain/app versions, config hash, expected/actual, PASS/FAIL/BLOCKED/NOT_RUN, hashes.

Bằng chứng nhạy cảm có thể là reference do evaluator giữ, không phải file candidate đọc được.

## 6. Truyền thông

- SEV-1: thông báo ngay cho owner và security; nội dung chỉ gồm mô tả + reference, không value.
- Cập nhật trạng thái theo mốc: phát hiện → contain → khôi phục → hậu sự cố.
- Không công bố "đã an toàn" khi gate chưa chạy lại đạt; không hứa mốc thời gian chưa xác nhận.

## 7. Hậu sự cố

1. **Root cause:** xác định nguyên nhân gốc, không dừng ở triệu chứng; ghi rõ điều còn unknown và owner.
2. **Gate re-run:** chạy lại gate phù hợp trước khi phát hành lại:
   `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/release-gate.ps1` và
   `rtk cargo test -p wind-evaluation --locked` cho S01–S16.
3. **Release hold:** giữ last-good stable; mọi sửa đổi là candidate mới đi qua cùng gate.
4. **Không sửa artifacts đã ký tại chỗ:** phát hành digest mới, không chỉnh bytes/version tại chỗ.
5. Cập nhật runbook/ADR nếu phát hiện bước còn phải đoán; ghi vào run mới, không sửa evidence cũ.

## 8. Mẫu timeline sự cố

```text
detected_at  : <ISO-8601>
kind         : BETA_BREACH | CREDENTIAL_REVOKE | ...
contained_at : <ISO-8601>
action       : stop beta / revoke / restore / hold
outcome      : resolved=..., resumed=..., held_unknown=[...]
evidence_ref : artifacts/evidence/target-v1/WA10/<run-id>/
owner        : <tên>
next_step    : <một hành động cụ thể>
```

Điều kiện đóng: root cause có owner, gate đã chạy lại đạt cho scope, không còn SEV-1,
và release hold được dỡ bằng một quyết định có ghi lại.
