# Reference Environment — G00-01

Trạng thái: khóa tại G00-01. Mọi thay đổi phải ghi ngày + lý do. Nguồn: [mvp-acceptance §2](../../operations/mvp-acceptance.md), [ADR-014](../../adr/ADR-014-technology-and-capability-baseline.md).

## 1. Windows reference

| Hạng mục | Giá trị chốt | Ghi chú |
|---|---|---|
| OS máy chuẩn A | Windows 11 Home Single Language 25H2, build 10.0.26200.9445 | Chạy không quyền Administrator |
| OS tối thiểu | Windows 11 x64 22H2+ | WGC cần ≥10.0.17763; job object/AppContainer có từ trước |
| Kiến trúc | x86_64-pc-windows-msvc | Không hỗ trợ khác ở G00–G04 |
| Shell nền | cmd.exe (10.0.26200) + Windows PowerShell 5.1 (5.1.26100.9444) | SP-02 đã dùng cả hai |
| Quy tắc shell | `ProcessSpec` explicit executable/argv hoặc script bound; **không** nối chuỗi model thành shell command | G04 §shell tools |

## 2. Hardware reference (máy chuẩn A)

| Hạng mục | Giá trị |
|---|---|
| Máy | ASUS ROG Strix G16 G615JMR |
| CPU | Intel Core i7-14650HX, 16 cores / 24 logical |
| RAM | 31.6 GB |
| Disk | NVMe WD PC SN5000S 954 GB |
| GPU | NVIDIA RTX 5060 Laptop 8 GB (driver 610.74) + Intel UHD |
| Audio | Realtek HD Audio; NVIDIA/Intel audio; webcam ASUS FHD |

Máy tối thiểu acceptance: Windows 11 x64 22H2+, 16 GB RAM, ≥20 GB trống, mạng tới provider. **Không yêu cầu GPU cho G00–G04.**

## 3. Toolchain

| Thành phần | Phiên bản | Ghi chú |
|---|---|---|
| Rust | rustc/cargo 1.97.1 MSVC, edition 2021 | Pin `rust-toolchain.toml` ở G01 |
| Python | CPython 3.11.15 + `jsonschema` 4.26.0 | Contract test G00 + worker fixture; không bắt buộc cho runtime MVP (UC-12) |
| SQLite | 3.45.0 bundled (`rusqlite 0.31`) | SP-03 |
| Git | 2.55.0.windows.2 | Read-only `git status/diff` ở MVP; thiếu git → `CAPABILITY_UNSUPPORTED` |

## 4. Repository fixture

| Hạng mục | Quyết định |
|---|---|
| Fixture | `fixtures/repo-mini/` — lỗi off-by-one trong `src/calc/statistics.py`; test fail trước / pass sau |
| Cách dùng | Copy vào temp workspace mỗi lần chạy (kết quả lặp lại); **không** chạy trực tiếp trên fixture gốc |
| Git | Fixture gốc không chứa `.git`; scenario cần diff (`M1-A06`) yêu cầu workspace temp `git init` + baseline commit trước khi chạy (G04 thực hiện) |
| Dữ liệu cấm | Không secret, không dữ liệu cá nhân, không license bên thứ ba |
| Task set | `fixtures/tasks-20.jsonl` (20 task, cost/latency cap mỗi task) |

## 5. Provider/model MVP

| Hạng mục | Chốt |
|---|---|
| Provider MVP | OpenRouter (một credential, nhiều model); scripted adapter cho CI |
| Model smoke/CI | `openai/gpt-4o-mini` — đã smoke live (SP-06 C2) |
| Primary MVP (ứng viên) | `anthropic/claude-sonnet-5` — chốt sau smoke G03 |
| Fallback (ứng viên) | `openai/gpt-5.1` — chốt sau smoke G03 |
| Reasoning smoke | `openai/gpt-5-nano` (tách reasoning) — SP-06 C7 |
| Credential | `OPENROUTER_API_KEY` từ env/OS keyring; **không commit**; chỉ gateway/secret store giữ |

Đây là **MVP reference provider**, không phải quyết định provider architecture cuối cùng (G08).

## 6. Test directory và storage root

| Hạng mục | Quy ước |
|---|---|
| Rust test | `tests/rust/{unit,contracts,component,security,...}` (G01) |
| Contract test G00 | `schemas/tests/` (pytest) |
| Spike | `spikes/SP-XX/` + evidence `spikes/SP-XX/evidence/run.json` |
| Evidence G00 | `evidence/g00/` (index) |
| Acceptance evidence | `docs/operations/evidence/<UC-ID>/` |
| Storage root | `.wind/` tại workspace root; là vùng được bảo vệ — không nằm trong `allowed_paths`, workspace-write không tự cho phép ghi `.wind` |
| Writer | Một runtime là authority writer cho mỗi storage root (ADR-004) |
