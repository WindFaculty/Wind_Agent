# Router service — Migration và Rollback

Quy trình chuyển Wind từ **gateway in-process** sang **standalone router service**
(ADR-017) và quy trình rollback an toàn về in-process. Nguồn:
[ADR-017](../adr/ADR-017-standalone-router-service-and-request-lifecycle.md),
[ADR-018](../adr/ADR-018-target-v1-baseline.md),
[router_configuration.md](router_configuration.md).

## 1. Quyết định và phạm vi

- **Chủ sở hữu vòng đời:** router service sở hữu *logical request* (queue, chọn
  key, quota, retry/fallback, deadline, persistence, recovery); Wind sở hữu *task*.
- **Một tầng retry:** chỉ router retry/fallback. Wind không retry provider; khi
  mất kết nối thì truy vấn lại request cũ trước.
- **Phạm vi triển khai:** **một router instance** phục vụ **nhiều Wind client**,
  bind loopback, xác thực local token. Active-active nhiều writer trên cùng SQLite
  không nằm trong phạm vi.
- **Không fallback ngầm:** khi đã cấu hình router, Wind chỉ đi router. Service lỗi
  thì báo lỗi rõ; không tự quay về gateway in-process để tránh tách đôi quota
  state và tạo request trùng.

## 2. Checklist trước chuyển đổi

- [ ] ADR-017 và `docs/operations/router_configuration.md` đã được đọc và chấp nhận.
- [ ] `WIND_ROUTER_DB` nằm trên đĩa cục bộ ổn định, đủ dung lượng, có backup.
- [ ] Token local được sinh và phân phối qua secret manager (không commit).
- [ ] `WIND_ROUTER_CONFIG` đã validate (provider/model, credential_id, quota group,
      cost policy) và secret chỉ là `env://…`; pool đúng quota group (§4 tài liệu
      cấu hình). Bind non-loopback bắt buộc token.
- [ ] Cost policy ở chế độ `FreeOnly` (mặc định) hoặc authorization paid tường minh.
- [ ] Test tích hợp đạt: `cargo test -p wind-router` (gồm 12 kịch bản Phase 7,
      production config, retention và kiểm thử đa tiến trình).
- [ ] Live smoke đã chạy trên provider thật (`scripts/router-live-smoke.ps1`) và
      evidence được lưu (`evidence/router-live-smoke/`).
- [ ] Kế hoạch rollback đã được review (mục 6).
- [ ] Có nơi lưu version SHA của binary router và config hash của pool.

## 3. Giai đoạn chuyển đổi

### Bước 1 — Chạy router service

```powershell
$env:WIND_ROUTER_ADDR="127.0.0.1:8099"
$env:WIND_ROUTER_TOKEN="<local-secret>"
$env:WIND_ROUTER_DB="D:\wind-state\router.db"   # đĩa cục bộ, WAL
$env:WIND_ROUTER_CONFIG="D:\wind-state\router.json"  # provider thật + credential pool
cargo run -p wind-router
```

Service chạy **recovery sweep** khi khởi động: request `Running` chuyển
`RecoveryRequired`; request đã commit bị `Failed(Interrupted)`; request chưa commit
và còn deadline được đưa lại hàng đợi; `WaitingRetry` giữ nguyên cooldown;
request quá deadline chuyển `Expired`. Retention prune chạy ngay sau đó và định
kỳ theo `service.retention.prune_interval_ms`.

### Bước 2 — Smoke test

```powershell
$env:WIND_ROUTER_URL="http://127.0.0.1:8099"
$env:WIND_ROUTER_TOKEN="<local-secret>"
wind router status          # liveness UP + readiness READY + api/service version
wind router meta            # api_version + service_version
wind router requests        # danh sách (có thể rỗng)
```

### Bước 3 — Chạy song song để đối chiếu

Gateway in-process **vẫn được dựng** ngay cả khi router được cấu hình (ADR-017
§3.5), để `wind models`/`wind providers` và so sánh vẫn hoạt động. Chạy một tập
task chẩn đoán nhỏ qua router (đặt env cho một nhóm worker) và đối chiếu
timeout/attempts/usage/reward. **Không** dùng điểm benchmark làm điều kiện nghiệm
thu duy nhất; router đúng phải phục hồi và báo lỗi chính xác kể cả khi model giải
sai bài.

### Bước 4 — Cắt mặc định

Đặt `WIND_ROUTER_URL` + `WIND_ROUTER_TOKEN` cho toàn bộ Wind worker/CLI
(khuyến nghị: rolling theo worker). Kiểm tra `runtime.models.router_backed()` trả
`true`. Từ thời điểm này Wind không giữ provider key.

### Bước 5 — Theo dõi

Theo dõi `/health/ready`, `wind router requests`, log service, và tỉ lệ
`WaitingRetry`/`Expired`/`Failed`. Scrape `GET /metrics` (kèm token) để theo dõi
`wind_router_requests_total`, `wind_router_timeouts_total{kind=…}`,
`wind_router_abandoned_workers` và gauge slot/queue. Xem mục 5.

## 4. Zero-downtime và restart router

Client **không giữ trạng thái request**: mọi request được persist trong SQLite và
có thể được truy vấn lại bằng `request_id`/`idempotency_key`.

Restart router an toàn:

1. Dừng process router (SIGINT/TerminateProcess). Client đang stream sẽ thấy lỗi
   transport và **không** tạo attempt mới.
2. Khởi động lại cùng `WIND_ROUTER_DB` và cùng token. Recovery sweep chạy.
3. Client reconnect: `RouterClient::stream_until_terminal` nối lại từ `after_seq`;
   `RouterModelPort::attach` / `RouterAdmin::stream_events` replay log đã lưu.
   Request đã hoàn tất trả kết quả cũ; request `WaitingRetry` tiếp tục chờ tới
   `next_eligible_at`; request đã commit khi crash trả `Failed(Interrupted)` và
   attempt được đánh dấu `UnknownOutcome` (không bao giờ stitch).

Bất biến: một logical request luôn có **đúng một** kết quả cuối; `owner_generation`
(fencing token) ngăn attempt thuộc generation cũ ghi đè generation mới.

Ghi chú giới hạn phạm vi: vì là **một instance + SQLite single-writer**, "zero
downtime" ở đây nghĩa là *request sống qua restart và client phục hồi trơn tru*,
không phải active-active. Nếu cần cửa sổ phục vụ liên tục tuyệt đối, phải mở rộng
kiến trúc (nhiều instance + store dùng chung) — nằm ngoài phạm vi ADR-017.

Quy trình rolling cho client:

```text
worker cũ: WIND_ROUTER_URL=A  ->  worker mới: WIND_ROUTER_URL=A
không đổi endpoint khi rolling client; chỉ restart từng worker.
```

## 5. Vận hành và giám sát

### Lệnh CLI

| Lệnh | Dùng khi |
|---|---|
| `wind router status` / `health` | Kiểm tra liveness + readiness + version. |
| `wind router meta` | Đối chiếu `api_version`/`service_version` giữa client và service. |
| `wind router requests --limit N` | Xem request gần đây, mới nhất trước. |
| `wind router request <id>` | State, attempts, lỗi redacted (không secret/reasoning). |
| `wind router cancel <id>` | Hủy idempotent; hiệu lực cả khi queued/waiting/streaming. |
| `wind router metrics` | Prometheus text (counters + gauges). |
| `wind router prune` | Retention prune terminal requests theo policy. |

### Sự kiện/trạng thái cần chú ý

| Hiện tượng | Nguyên nhân có thể | Hành động |
|---|---|---|
| Nhiều `WaitingRetry` kéo dài | Tất cả key cooldown/quota group cạn | Kiểm tra audit pool, thêm key/group; đảm bảo Google group đúng project. |
| `failed` với `ModelAccessDenied` | Route paid không được phép | Thêm authorization hoặc dùng model free. |
| `/health/ready` trả 503 | Store lỗi (khoá file/đĩa) | Kiểm tra ổ đĩa/khoá; không xóa DB. |
| Request `Failed(Interrupted)` sau restart | Crash sau commitment | Đúng thiết kế: không replay mù; chạy lại task nếu cần. |
| `queue_full` (503) | Hàng đợi vượt `max_pending_requests` | Giảm tải hoặc tăng knob (cân nhắc bộ nhớ). |

### Dữ liệu và backup

- DB gồm `router_requests`, `router_attempts`, `router_events`, `router_ownership`,
  `router_request_policy`, `router_quota_windows` (WAL) — nguồn: `src/persistence/schema.rs:14,57,72,81,87,113`.
  Cộng thêm `router_budget_reservations` + `router_budget_generations` trong budget
  journal và `router_writer_lock` trong file khoá `<WIND_ROUTER_DB>.writer.lock`
  (`src/budget_journal.rs:78,96`, `src/writer_lock.rs:12`). Backup nhất quán bằng
  cách dừng service (hoặc dùng backup WAL-aware) rồi copy cả `.db`, `-wal`, `-shm`
  — cộng file budget journal và file `.writer.lock` cạnh nó.
- Attempt log **không** chứa secret/API key/reasoning. Dữ liệu terminal được
  giới hạn bằng `service.retention` (tuổi + số lượng, mặc định 30 ngày/50.000) và
  prune tự động lúc khởi động/định kỳ; prune thủ công bằng `wind router prune`.
  **Request chưa terminal không bao giờ bị xoá.**
- Không đặt DB trên filesystem chia sẻ/không ổn định.

## 6. Rollback về in-process gateway

### Khi nào rollback

- Service không đáp ứng SLO sau khi đã kiểm tra cấu hình/ổ đĩa.
- Phát hiện lỗi nghiêm trọng ở router mà bản vá không kịp.
- Cần quay lại để đối chiếu baseline.

### Nguyên tắc an toàn

> **Không chạy đồng thời hai tầng sở hữu retry trên cùng công việc.** Rollback là
> chuyển cấu hình Wind về in-process; router phải **dừng** trước khi cắt để tránh
> hai nơi cùng credit quota hoặc tạo request trùng. Không có fallback ngầm.

### Các bước rollback

1. **Drain:** đợi request đang chạy về terminal hoặc chủ động `wind router cancel`
   cho các request có thể hủy. Ghi lại `request_id` chưa xử lý để chạy lại thủ công.
2. **Dừng router** sau khi hàng đợi rỗng (hoặc chấp nhận các request còn lại là
   `Expired`/`Interrupted`).
3. **Bỏ cấu hình router ở Wind:** gỡ `WIND_ROUTER_URL` và `WIND_ROUTER_ADDR` khỏi
   môi trường của mọi worker/CLI. Khi đó composition root dùng `GatewayModelPort`.
4. **Đảm bảo Wind có credential/provider config in-process:** provider instances,
   `WIND_CREDENTIAL_NAMESPACE`/biến môi trường secret, cost policy. Đây là điểm dễ
   sót nhất vì trước đó secret chỉ nằm phía router.
5. **Restart worker**; xác nhận `runtime.models.router_backed() == false`.
6. **Kiểm chứng:** chạy một turn nhỏ, kiểm tra `wind models`/`wind providers`, xác
   nhận usage/attempts hợp lý.

Rollback không xóa `router.db`; giữ lại để audit/đối chiếu và có thể bật lại
router sau.

### Hệ quả cần chấp nhận khi rollback

- Mất quản lý quota tập trung: mỗi process tự giữ health/cooldown; có thể tái diễn
  retry storm khi nhiều worker dùng chung account (động lực chính của ADR-017).
- Request đang chờ/đang stream ở router không tự chuyển sang in-process; phải chạy
  lại task (idempotency key phía Wind/task cần đảm bảo không nhân đôi side-effect).
- Không có retry xuyên process; deadline/commitment barrier quay về trong từng
  process.

## 7. Ma trận quyết định rollback

| Tình huống | Hành động khuyến nghị |
|---|---|
| `/health/ready` 503 do khoá file tạm thời | Khắc phục ổ đĩa, restart router; **không** rollback. |
| Nhiều 429 dây chuyền do thiếu key/quota group | Bổ sung key/đúng group; **không** rollback. |
| Lỗi binary router chưa có bản vá | Drain + rollback in-process. |
| Cần đối chiếu baseline có kiểm soát | Rollback tạm cho nhóm worker nhỏ, giữ router cho nhóm còn lại (khác workspace/DB). |
| Mất secret/provider config ở Wind | Sửa cấu hình trước khi rollback; nếu không, giữ nguyên router. |

## 8. Tham chiếu

- [router_configuration.md](router_configuration.md)
- [ADR-017 — Standalone router service](../adr/ADR-017-standalone-router-service-and-request-lifecycle.md)
- [ADR-018 — Target v1 baseline](../adr/ADR-018-target-v1-baseline.md)
- [router-contract.md](../architecture/router-contract.md)
- `services/router/wind-router/README.md`
