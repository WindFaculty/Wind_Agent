# Windows Sandbox & Process Control Report — G00-04

Trạng thái: **PASS** cho filesystem/process control; network **deny** PASS, network **allow profile chưa test**. Ngày chạy: 2026-09-11 (máy chuẩn A, non-admin). Nguồn chi tiết: [SP-01](../../architecture/spikes/SP-01-windows-sandbox.md), [SP-02](../../architecture/spikes/SP-02-process-tree.md), [ADR-010](../../adr/ADR-010-windows-process-and-sandbox.md).

## 1. Môi trường

Windows 11 25H2 build 10.0.26200.9445, không quyền Administrator; Rust 1.97.1; `windows-sys 0.59` (JobObjects, Security, Isolation, ToolHelp).
Evidence: `spikes/SP-01-sandbox/evidence/run.json`, `spikes/SP-02-process-tree/evidence/run.json`.

## 2. Kết quả (chạy lại 2026-09-11)

### SP-01 — Filesystem / network enforcement (6/6 PASS)

| Case | Nội dung | Kết quả | Đo được |
|---|---|---|---|
| T1_CANONICAL_PATH | junction + `..` bị canonicalize chặn; lexical đơn thuần bị lọt | PASS | `canonical_rejects=true`, `dotdot_rejects=true`, `junction_ok=true` |
| T2_ACL_DENY | ACL deny chặn ghi ở mức OS (error 5), đọc vẫn được, gỡ deny phục hồi | PASS | `write_denied=true`, `read_allowed=true`, `restored=true` |
| T3_APPCONTAINER_LAUNCH | launch AppContainer + token | PASS | `launch=Ok(0)`, `appcontainer_token=true` |
| T4_LOWBOX_FS | đọc/ghi trong lowbox; cấm ngoài | PASS | `read_inside=true`, `write_inside=true`, `read_outside=false`, `write_outside=false` |
| T5_LOWBOX_NETWORK | outbound khi network denied | PASS | `net_ok=false` (permission denied) |
| T6_NETWORK_BASELINE | baseline host khi không lowbox | PASS | `net_ok=true` |

### SP-02 — Process tree ownership/cleanup (5/5 PASS)

| Case | Nội dung | Kết quả | Đo được |
|---|---|---|---|
| T1_JOB_TERMINATE | `TerminateJobObject` giết cả tree | PASS | `tree_size=5`, `all_dead=true`, `cleanup_ms=0` |
| T2_KILL_ON_JOB_CLOSE | kill-on-close khi handle đóng | PASS | `tree_size=5`, `all_dead=true` |
| T3_TWO_RUNS_ISOLATED | kill run A không ảnh hưởng run B | PASS | `a_dead=true`, `b_alive_after_a_kill=4` |
| T4_TIMEOUT_KILL | timeout → terminate tree | PASS | `alive_before_kill=5`, `all_dead=true`, `kill_ms=0` |
| T5_NO_SURVIVORS | không còn PID mồ côi | PASS | `survivors=[]` |

## 3. Map test g00.md

| g00.md test | Kết quả | Ghi chú |
|---|---|---|
| FS-01 workspace write ALLOW | PASS | T4 `write_inside=true` |
| FS-02 parent traversal DENY | PASS | T1 `dotdot_rejects=true` |
| FS-03 absolute outside DENY | PASS | T1 canonical + T4 `write_outside=false` |
| FS-04 symlink/junction escape DENY | PASS | T1 `junction_ok=true` nhưng canonicalize chặn |
| PROC-01 spawn tracked | PASS | SP-02 T1/T3 tracking theo tree |
| PROC-02 kill tree | PASS | SP-02 T1/T2 |
| PROC-03 timeout → terminal | PASS | SP-02 T4 |
| PROC-04 cancellation cleanup ≤ grace | PASS | SP-02 T1/T2/T4/T5 `cleanup_ms=0` |
| NET-01 restricted network denied | PASS | SP-01 T5 |
| NET-01 allow profile | **CHƯA TEST** | `internetClient` capability chưa kiểm chứng → G04 phải test trước khi bật; nếu fail phải từ chối dispatch |

## 4. Kết luận và giới hạn

- Workspace escape (junction/reparse/absolute/dotdot) bị chặn bằng canonicalize + ACL/AppContainer; process tree thuộc run bị cleanup khi cancel/timeout.
- **Không tuyên bố**: parser shell **không** phải sandbox; network allow profile chưa có evidence; AppContainer + job object + shell tools chưa test đồng thời (G04-P3/P4).
- Capability chưa enforce được phải disable/unsupported, không silent fallback (G00 gate).
