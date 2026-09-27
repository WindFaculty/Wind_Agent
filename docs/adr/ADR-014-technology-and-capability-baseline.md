# ADR-014 — Technology và capability baseline

- Trạng thái: **accepted có điều kiện** (provider smoke live đã chạy; model primary/fallback xác nhận ở G03)
- Owner: kiến trúc/Rust + provider integration
- Ngày: 2026-09-11
- Giai đoạn sử dụng: G01/G03/G12
- Nguồn: [mvp-acceptance §2](../operations/mvp-acceptance.md), [capability catalog](../architecture/capability-catalog.json), [SP-06](../architecture/spikes/SP-06-provider.md), [SP-07](../architecture/spikes/SP-07-recording.md) — tài liệu "target architecture" cũ đã bị xoá khi dọn lại cây thư mục 2026-09

## 1. Vấn đề

Cần khóa toolchain, thư viện, provider/model thử và máy chuẩn để G01–G04 reproduce được. Phiên bản và API phải được xác minh tại thời điểm thực hiện, không dựa vào ký ức.

## 2. Baseline đã đo trên máy chuẩn A (2026-09-11)

| Hạng mục | Phiên bản chốt | Ghi chú |
|---|---|---|
| OS | Windows 11 25H2 (10.0.26200) | Máy chuẩn A: ASUS ROG Strix G16, i7-14650HX, 31.6 GB, NVMe 954 GB |
| Rust | 1.97.1 (MSVC, host x86_64-pc-windows-msvc), edition 2021 | Pin bằng `rust-toolchain.toml` ở G01 |
| Python | CPython 3.11.15 + uv 0.11.28 | Optional cho G01–G04 (UC-12); worker G05 |
| SQLite | 3.45.0 bundled qua `rusqlite 0.31` + `libsqlite3-sys 0.28` | SP-03; bật `bundled` để không phụ thuộc DLL hệ thống |
| HTTP/TLS | `reqwest 0.13` (rustls, blocking) | SP-06; `default-features=false` |
| JSON | `serde`/`serde_json 1.0.x` | Dùng chung IPC/DTO |
| Windows API | `windows-sys 0.59` (JobObjects, Threading, Security, Isolation, ToolHelp) | SP-01/SP-02 |
| Hash | `sha2 0.10` | Artifact SHA-256 (SP-04) |
| FFmpeg | 8.1.2 full build (chỉ cho G11/G12, không phải dependency MVP) | SP-07 |
| GPU/audio | RTX 5060 Laptop (driver 610.74), Intel UHD, Realtek audio, webcam | SP-07 |

Máy tối thiểu chạy acceptance: Windows 11 x64 22H2+, 16 GB RAM, ≥20 GB trống, mạng tới provider; không yêu cầu GPU cho G00–G04.

## 3. Provider baseline (MVP)

- **Provider**: OpenRouter (một credential, nhiều model) cho adapter thật; scripted adapter cho CI.
- **Catalog xác minh live**: `GET /api/v1/models` ngày 2026-09-11 → 439 model, 373 có `tools`.
- **Model smoke/CI**: `openai/gpt-4o-mini` (128k ctx, $0.15/$0.60 per M) — đã smoke live.
- **Model reasoning kiểm chứng**: `openai/gpt-5-nano` — reasoning tách content, `reasoning_tokens=64`, cost ghi nhận (SP-06 C7).
- **Ứng viên primary MVP**: `anthropic/claude-sonnet-5` (1M ctx, $2/$10).
- **Ứng viên fallback**: `openai/gpt-5.1` (400k ctx, $1.25/$10).
- **Điều kiện chốt**: trước G03 phải chạy 1 request nhỏ với primary và fallback; nếu hành vi tool-call/reasoning khác fixture thì cập nhật ADR-008/ADR-014.
- Credential: `OPENROUTER_API_KEY` từ env/OS keyring; **không** commit; provider chỉ nhận key tại ranh giới gateway (ADR-001/009).

## 4. Capability matrix đã kiểm chứng

| Capability | Trạng thái G00 | Nguồn |
|---|---|---|
| Text streaming + usage/cost | Đạt (live) | SP-06 C2 |
| Tool call fragment + assemble | Đạt (live) | SP-06 C3 |
| Reasoning tách content + budget | Đạt (live) | SP-06 C7 |
| Error shape 4xx | Đạt (live) | SP-06 C5 |
| Cancel phía client | Đạt (drop <1 ms) | SP-06 C4 |
| Fixture SSE offline cho CI | Đạt | SP-06 C6 |
| Rate limit/quota/failover | Chưa test | G03/G08 |
| Streaming provider thứ hai | Chưa test | G08 |
| NVENC encode | Đạt (656 ms cho 1080p30 2 s) | SP-07 |
| WGC/WASAPI capture | Chưa test (deferred) | G11/G12 |

## 5. Quy tắc phụ thuộc

- Pin phiên bản cụ thể trong `Cargo.toml`/`uv.lock`; không dùng wildcard; `Cargo.lock` commit.
- **Phía npm (thêm 2026-09-27, theo [ADR-021](ADR-021-desktop-ui-react-vite.md))**: pin
  version chính xác trong `package.json` — không `^`, không `~`; `package-lock.json`
  commit; cài bằng `npm ci` (không phải `npm install`) ở cả CI lẫn máy dev. Node ghim
  bằng `apps/desktop-app/.nvmrc` và `actions/setup-node`. Lý do: `npm install` không khoá
  cây phụ thuộc, nên nó mở lại đúng lỗ hổng tái lập mà dòng trên khoá cho phía Cargo.
- `spikes/` là code thử, không phải dependency sản phẩm; khi G01 tạo workspace thật, không copy nguyên các crate spike.
- Provider SDK: không dùng SDK chính thức ở MVP; adapter tự viết trên `reqwest` để giữ canonical schema (invariant 86/87). Xem lại ở G08.
- Giấy phép dependency: rà soát ở G01 (đặc biệt FFmpeg nếu đóng gói sidecar G12).

## 6. Phương án đã cân nhắc

- **SDK provider chính thức**: bác bỏ cho MVP — khóa semantics theo vendor, khó canonical.
- **Chỉ dùng một model cố định**: bác bỏ — cần fallback trước commitment; giữ catalog tối thiểu.
- **Native-tls thay rustls**: cân nhắc; chọn rustls để tránh phụ thuộc OpenSSL/SChannel và dễ build tái lập.
- **Bundled SQLite vs DLL hệ thống**: chọn bundled để phiên bản xác định.

## 7. Invariants liên quan

20–23, 26, 27, 33, 86, 87.

## 8. Evidence

- [SP-03](../architecture/spikes/SP-03-sqlite-durability.md) (SQLite 3.45.0), [SP-04](../architecture/spikes/SP-04-artifact-atomic-write.md) (sha2), [SP-05](../architecture/spikes/SP-05-python-ipc.md) (IPC), [SP-06](../architecture/spikes/SP-06-provider.md) (provider live), [SP-07](../architecture/spikes/SP-07-recording.md) (NVENC/audio).
- Evidence JSON: `spikes/SP-*/evidence/run.json`.

## 9. Điều kiện còn lại

- Smoke primary/fallback thật (G03); rate limit/failover (G03/G08).
- `rust-toolchain.toml` + lockfile thực tế (G01); license review (G01/G12).
- Capture WGC/WASAPI (G11/G12) — chưa tuyên bố hỗ trợ.
