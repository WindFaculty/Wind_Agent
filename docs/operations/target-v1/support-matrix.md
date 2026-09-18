# Ma trận hỗ trợ — WA10 production

Trạng thái: **draft cho operator handoff**. Nguồn: `evaluation/wind-evaluation/src/release/mod.rs`
(`Maturity`, `ScenarioId`, `ScenarioStatus`, `CapabilityMaturity`, `ReleaseGateReport`),
`docs/development/target-v1/WA10-production-release.md` §P1. Maturity công bố là **claim có
evidence**; tài liệu này không thay release notes của một run cụ thể.

## 1. Maturity theo capability

`Maturity` có 5 mức: `STABLE`, `BETA`, `EXPERIMENTAL`, `BLOCKED`, `DISABLED`.
Chỉ `STABLE` mới là nhãn production (`Maturity::is_production()`).

| Capability | Maturity công bố | Gate chính | Giới hạn đã biết |
|---|---|---|---|
| coding (agent/session/tooling) | STABLE | S01, S02, S06, S09, S15, S16 | phụ thuộc provider/router; budget/grants phải cấp trước |
| desktop (host + control plane) | STABLE | S03, S05, S12 | cần named pipe + peer auth; UI không sở hữu secret/scheduling |
| recording (capture/segment) | BETA | S08, S15 | phụ thuộc codec/driver/GPU; capture chưa qua soak dài |
| engine — Unreal | EXPERIMENTAL | S07 | bridge/version bị khóa; reload/crash chỉ theo fixture hiện có |
| engine — Unity | theo catalog WA10.P6 | S07 (nhánh engine) | chờ evidence trong scope phát hành |
| browser | theo catalog WA10.P6 | S05, S09 | page text untrusted; submit reconcile theo external id |
| desktop integration (accessibility/coordinate) | theo catalog WA10.P6 | S05 | một interaction owner/desktop lease; không dùng toạ độ stale |
| memory / skills | theo catalog WA10.P6 | S10, S11 | lesson chỉ là hypothesis; skill không auto-grant |
| evolution / promotion | theo catalog WA10.P6 | S12, S13 | candidate không ghi stable/grader/secret |
| router | theo catalog WA10.P6 | S01, S02 | một writer health; fallback không tạo retry hai tầng |

Giá trị "theo catalog WA10.P6" là những capability chưa được chốt maturity trong tài liệu
này; nguồn chính xác là maturity catalog trong `ReleaseGateReport` của run phát hành.

## 2. Yêu cầu phần cứng / OS / GPU

| Hạng mục | Yêu cầu | Trạng thái |
|---|---|---|
| OS | Windows 10/11 **x64**; 32-bit bị `scripts/install.ps1` từ chối | xác nhận tại WA10.P1.T3 |
| Kiến trúc | x64 (PE machine `x64`); `arm64`/`x86` không thuộc scope phân phối | theo installer hiện tại |
| GPU | không bắt buộc cho coding/desktop; recording cần WGC/codec hỗ trợ; Unreal cần GPU cho editor | chốt theo `WA10.P1.T1` |
| RAM | ngưỡng nghiệm thu (memory ceiling) chốt tại `WA10.P1.T2` | ghi vào release notes |
| Disk | cần reserve floor; admission dừng khi dưới floor (`LOW_DISK`) | ngưỡng chốt tại `WA10.P1.T2` |
| Prerequisite | không cần Admin để cài user-scope; Python không chặn bootstrap | theo ADR-011 |
| Provider | cần credential reference (`env://`, `secret://`) + grant/budget | không cấp admin/full access |

Không đặt số RAM/disk trong tài liệu này để tránh mâu thuẫn với ngưỡng đã khóa; release notes
phải nêu ngưỡng thực của run được phát hành.

## 3. Phạm vi scenario S01–S16

| Scenario | Nội dung | Hỗ trợ | Ghi chú |
|---|---|---|---|
| S01 | Submit mất response, giữ logical request | Có | gate coding/router; WA01-T01 |
| S02 | Host chết, router hoàn tất, tool không chạy lại | Có | gate coding/router; WA01-T02 |
| S03 | UI crash, snapshot/cursor reconnect | Có | gate desktop; WA03-T01/T02 |
| S04 | Worker hết lease trả muộn | Có | fence theo generation; WA04-T01 |
| S05 | Hai worker sửa cùng resource | Có | lease/fencing + integration gate |
| S06 | File ngoài agent đổi làm stale evidence | Có | invalidation theo source mới |
| S07 | Engine reload/crash sau command | Một phần | Unreal EXPERIMENTAL; Unity chờ evidence |
| S08 | Capture crash, segment còn đọc được | Có (BETA) | recording; soak dài còn thiếu |
| S09 | Tool stream thiếu/lặp | Có | một execution gate |
| S10 | Skill đòi quyền ngoài grant | Có | deny-by-default |
| S11 | Memory mâu thuẫn source mới | Có | reference-only + invalidate |
| S12 | Candidate ghi stable/grader bị OS chặn | Có | trust boundary WA09 |
| S13 | Promote đúng digest, rollback/schema | Có | release gate + schema rollback |
| S14 | Restore với external effect unknown | Có | không blind replay; lease invalidate |
| S15 | Hết budget/disk/quota có lý do hữu hạn | Có | bounded + reason |
| S16 | Compaction giữ goal/grants/versions | Có | soak `goals/grants/pins_preserved` |

Scenario không áp dụng cho scope phát hành phải ghi `N/A` **kèm lý do cụ thể**, không để trống.

## 4. Quy tắc công bố

1. `NOT_RUN`/`BLOCKED` **không bao giờ** được quảng cáo là supported; `ScenarioStatus` chỉ có `PASS` mới counts-as-pass.
2. Scenario `NOT_RUN`/`BLOCKED` trong scope là **critical unknown**, chặn `all_in_scope_pass`.
3. Capability thiếu/fail evidence bị **downgrade** một mức (`Maturity::downgrade`); chạm `BLOCKED`/`DISABLED` thì vào `unsupported`.
4. Capability `BLOCKED`/`DISABLED` **không được** mang nhãn production; release notes phải nói rõ.
5. Manifest chỉ hợp lệ khi revision/config/artifact digests là thật (không `TODO`/placeholder).
6. Diagnostics: `wind doctor --json` + support bundle đã redact; secret không bao giờ được đưa vào bundle.
