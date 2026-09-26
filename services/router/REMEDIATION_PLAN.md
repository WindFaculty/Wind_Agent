# wind-router — Kế hoạch hoàn thiện (2026-09-26)

Kế hoạch sửa `services/router` (`wind-model` + `wind-router`) trước khi chịu tải
thật. Quyết định kiến trúc đã chốt: **ADR-017 §4 bước 4 — một tầng duy nhất sở hữu
retry/fallback, đó là Router service.**

Trạng thái tại lúc lập kế hoạch: `cargo check -p wind-model -p wind-router --locked` sạch.
Toàn bộ finding dưới đây đã đọc code xác nhận, không phải suy đoán.

> **Cập nhật 2026-09-26:** Phase 1 + Phase 2 đã xong, xem mục 11. Bốn mục của
> Phase 2 trong bản kế hoạch này bị chứng minh là **sai** khi kiểm chứng (dead code
> hoá config surface sống), và đề xuất sửa B6 trong mục 2 **không dò được bug nó
> nhắm tới**. Đọc mục 11 trước khi làm Phase 3+.

---

## 0. Quyết định đã chốt

| # | Câu hỏi | Trả lời | Hệ quả cho kế hoạch |
|---|---|---|---|
| Q1 | Một hay hai engine retry? | Gateway = executor, router = engine | Đúng ADR-017 §4.4. Phase 6 |
| Q2 | Trạng thái triển khai? | Sắp launch, cần chịu tải thật | Ưu tiên bug chặn + hạ tầng, không cắt bớt durability |
| Q3 | Nhiều process chung DB? | **Có** | Giữ shared health store, WAL, journal generation. Phase 4 là bắt buộc |
| Q4 | Phạm vi lần này? | Phase 1+2, 3, 4, 5 | **Không** thực thi Phase 6 (xem mục 8) |
| Q5 | Vai trò 9router? | Tham khảo + muốn quota tracking | Phase 5 thêm quota window, lớn hơn dự kiến ban đầu |
| Q6 | Usage khi provider không trả? | Ước lượng như 9router | **Phá invariant I14** — xem mục 6.3 ràng buộc an toàn |
| Q7 | Nguồn lực? | 1 người, không deadline cứng | Làm tuần tự. Tổng ~5 tuần |

### Điểm cần nói thẳng

Q1 chọn hướng A nhưng Q4 **không** chọn Phase 6. Đây là mâu thuẫn có chủ ý, xử lý
bằng cách: Phase 6 trong kế hoạch này **chỉ viết ADR thực thi + đánh dấu code để
cắt, không xoá dòng nào.** Việc cắt ~2.100 LOC đưa sang kế hoạch sau. Phase 1-5
đều đúng bất kể Phase 6 có thực thi hay không.

---

## 1. Vì sao phải làm: 3 tầng retry đang chạy cùng lúc

ADR-017 §4 bước 4 (`ADR-017-...md:149`) đã viết rõ: *"Loại bỏ retry 2 tầng.
`RetryPolicy`/`RoutingBudgetPolicy`/health/cooldown chỉ còn hiệu lực trong service."*
Bước này **chưa bao giờ được thực thi.** Code hiện tại:

| Tầng | Module | LOC | Trạng thái |
|---|---|---|---|
| Dưới (`wind-model`) | `application/{dispatch,attempt,gateway,error,limits,metrics}.rs` + `routing/{budget,candidate,health,health/store,backoff}.rs` | ~3.500 | **đang chạy** |
| Trên (`wind-router`) | `router.rs` + `dispatch.rs` + `pool.rs` + `state.rs` + `timeout.rs` | ~4.700 | **đang chạy** |

Cả hai đều được cấu hình và nối vào nhau:

- `production.rs:903-904` nối `router_max_total_attempts` → `policy.budget.max_total_attempts` của `wind-model`
- `production.rs:562-574` bật `SqliteProviderHealthStore` dùng chung cho mọi gateway
- `production.rs:341-353` reject config gateway retry — nhưng chỉ chặn *config*, không chặn *code path*

3 bug nghiêm trọng nhất (mục 2) đều là hệ quả trực tiếp của việc có hai engine.

---

## 2. Sáu bug chặn (Phase 1)

Mỗi bug dưới đây đã đọc code xác nhận. Sửa được độc lập, không phụ thuộc Phase 6.

### B1 — Circuit breaker probe slot rò, provider bị brick vĩnh viễn

`wind-model/src/application/dispatch.rs:149` gọi `self.health.acquire()` **trước**
retry loop, tăng `probes_in_flight` (`routing/health.rs:225`). Slot chỉ được trả trong
`record_failure` / `record_success`. Nhưng vòng loop ngay sau đó là:

```rust
// dispatch.rs:195
if let Err(rejection) = ledger.authorize(&route, now) {
    budget_rejection.get_or_insert(rejection);
    break;              // <- thoát loop, KHÔNG release probe
}
```

`break` ra ngoài, sang candidate khác, probe slot của health key đó **mất vĩnh viễn**.
Với `half_open_probes: 1` (mặc định) mọi `acquire` sau đó trả `CircuitOpen`
(`health.rs:229`). Một request hết budget trong lúc cooldown vô hiệu hoá provider đó
cho cả vòng đời process.

**Sửa:** chuyển `self.health.acquire()` vào trong `loop` (ngay trước
`ledger.authorize`), hoặc giữ vị trí cũ và thêm release ở mọi `break`/`continue`.
Cách đầu gọn hơn và loại được class bug này thay vì vá từng đường thoát.

### B2 — `authorize()` tăng counter rồi mới trả lỗi, không rollback

`wind-model/src/routing/budget.rs:122-133`:

```rust
if self.provider_switches >= self.budget.max_provider_switches {
    return Err(BudgetRejection::ProviderSwitchesExhausted);
}
self.provider_switches += 1;                    // 126  đã mutate
...
if self.model_switches >= self.budget.max_model_switches {
    return Err(BudgetRejection::ModelSwitchesExhausted); // 130  return, không rollback
}
```

Một lần switch bị từ chối vẫn tiêu 1 switch token. Candidate hợp lệ kế tiếp bị
reject sớm với `ProviderSwitchesExhausted` — budget bị siết âm thầm, không ai
thấy log.

**Sửa:** tính `provider_bump` / `model_bump` thành 2 biến tạm, chỉ `+=` sau khi
cả hai ngưỡng đều pass.

### B3 — Provider `Completed` rồi `Error` sinh hai event terminal

`wind-model/src/application/attempt.rs:274` có guard `!assembler.saw_completed()`
cho nhánh **Cancelled**, nhưng nhánh **Error** (`attempt.rs:282`) không có.
`ARCHITECTURE.md:83` claim "no duplicate Error after commitment" — code không
thực thi claim đó.

**Sửa:** thêm cùng guard vào nhánh Error. Sửa tương tự cho
`dispatch.rs:527` (hiện dùng `let _ =` nên nuốt luôn lỗi của consumer — xem mục 3).

### B4 — Tool call mất âm thầm khi thiếu tên

`wind-model/src/streaming/assembler.rs:320` `std::mem::take(&mut self.tools)` đổi
map **trước**, rồi `return Err` ở `:323` khi gặp tool không có name. Các
accumulator còn lại trong iterator bị drop. `BTreeMap` duyệt tăng dần nên tool
thiếu name ở index 1 phá hủy mọi index ≥ 2. `saw_completed` đã set `true` ở `:261`
trước đó. Phá invariant I13 (fragmentation không đổi canonical output).

**Sửa:** validate toàn bộ map **trước**, rồi mới `std::mem::take`.

### B5 — Success trên một key gỡ cooldown của quota group

`wind-router/src/pool.rs:643-646`: `record_success` xoá `group.cooldown_until_utc`
vô điều kiện. Nhưng `record_rate_limit` cố ý cool cả group vì các key trong group
dùng chung quota. Success đồng thời trên key A sẽ gỡ 429 mà key B vừa đặt, và B
dispatch lại ngay — đúng thứ mà group cooldown sinh ra để chặn.

**Sửa:** xoá khối `if let Some(group) = ...` khỏi `record_success`. Group cooldown
chỉ được xoá bởi `reclaim_expired_probe` khi thực sự hết hạn.

### B6 — Budget journal giải phóng reservation của process còn sống

`wind-router/src/budget_journal.rs:281`:

```sql
UPDATE router_budget_reservations SET state = ?2, settled_usd = NULL WHERE state = ?1
```

`load()` chạy ở mọi `BudgetLedger::with_journal` (`budget.rs:296`) và đổi **mọi**
row `Held` thành `Unknown` mà không kiểm tra owner. Cột `generation` được ghi
(`schema.rs:44`, `budget_journal.rs:176`) và **không được đọc ở bất kỳ đâu** — verify:
toàn repo chỉ có 3 chỗ nhắc `generation`, cả 3 đều là write.

Vì Q3 xác nhận **nhiều router dùng chung DB**, đây là bug sản xuất: router thứ hai
khởi động sẽ âm thầm giải phóng reservation của router thứ nhất đang chạy →
`max_inflight` under-count. Mỗi lần restart là một lần hỏng budget enforcement.

**Sửa:** thêm `AND generation != ?3` với process identity hiện tại vào `WHERE`.
Cột đã có sẵn, chỉ thiếu predicate.

### Test bắt buộc cho Phase 1

| Bug | Test |
|---|---|
| B1 | Cooldown đang active + budget reject → `acquire` sau vẫn trả `Probe`, không phải `CircuitOpen` |
| B2 | `authorize` trả `Err` → `provider_switches()` không đổi |
| B3 | Provider emit `Completed` rồi `Error` → consumer nhận **đúng 1** event terminal |
| B4 | Tool call thiếu name ở index 0 → tool call index 1+ vẫn còn trong `build_response()` |
| B5 | 2 key cùng quota-group: key A success + key B vừa 429 → group cooldown **còn nguyên** |
| B6 | 2 process, process 2 start khi process 1 đang `Held` → `inflight` của process 1 không đổi |

**Ước lượng:** 2-3 ngày. Đây là phần nên làm đầu tiên bất kể mọi quyết định khác.

---

## 3. Xoá code chết và sửa lỗi nhỏ (Phase 2)

Deletion over addition. Không viết dòng mới nào trong phần xoá.

### 3.1 Xoá

| Mục tiêu | File:line | LOC | Lý do |
|---|---|---|---|
| Google protocol path | `catalog/google_quota.rs` + `data/google-quota-2026-09-21.json` | ~280 | Cả 2 composition root reject Google trước dispatch (`production.rs:819-829`). Nhánh chết hoàn toàn |
| `UnknownCostPolicy` | `domain/access.rs:169-191` + `routing/access.rs:129,227` | ~60 | Enum 1 biến thể; doc tự nói "only the fail-closed variant exists"; không mang thông tin |
| `TimeoutHierarchy::resolve`, `TimeoutProfile::reasoning` | `wind-router/timeout.rs:161,133` | ~90 | 0 caller ngoài test của chính nó; `RequestScope::effective_deadline_utc` đã implement cùng luật |
| `CredentialPool::next_eligible_at` | `wind-router/pool.rs:674` | ~15 | 0 caller **và nó mutate state dưới tên read-only** — gọi `acquire` nên tăng `active_in_flight` rồi drop lease. Cạm bẫy cho caller sau |
| `CredentialAction::Released` | `wind-router/pool.rs:143` | ~8 | Không bao giờ construct; `PoolInner::release` không push audit event nào |
| API chết | `RequestRegistry::{quota_scope,mark_expired}` (`state.rs:297,484`), `CredentialPool::group_snapshot` (`pool.rs:709`), `BudgetLedger::{available_usd,is_durable,with_default_cap}` (`budget.rs:363,316,311`) | ~70 | 0 caller |
| Metrics luôn bằng 0 | `wind-model/application/metrics.rs:55,59,91` | ~25 | Không có production caller. `snapshot()` trả `timeouts`/`cancelled_requests`/`stream_buffer_depth_max` luôn 0 |
| Dead "paid deferred" block | `wind-model/application/dispatch.rs:384-394` | ~11 | `visited[i]` được set cho **mọi** candidate trước mọi `continue`, và mọi lối ra sớm của outer loop đều là `return`. Tới dòng 384 thì mọi `visited` đã `true` → body không bao giờ chạy |
| `static_catalog.rs:587` `target_models()` | — | ~10 | 0 caller |
| 3 config knob chết | `ProviderInstanceConfig::max_output_tokens` (`config.rs:25`), `default_instance_id` (`:79`), `GatewayConfig::routing_budget()` (`:103`) | ~30 | Được set bởi 2 composition root (`wind-router/production.rs:800`), đọc bởi 0 nơi. Doc của `routing_budget` nói "single source of truth" là sai — `dispatch.rs:51` đọc thẳng `self.reliability.budget` |

### 3.2 Sửa

| File:line | Việc |
|---|---|
| `wind-router/budget.rs:347,523,554,584` | `eprintln!` → `tracing::error!` (4 chỗ). Mọi chẩn đoán khác trong crate đi qua `tracing`; 4 chỗ này không vào JSON subscriber, không được đếm metric |
| `wind-router/router.rs:985` | `unreachable!()` → `_ => return Ok(())`. `panic!` trong non-test code chỉ để thoả exhaustiveness là miễn phí |
| `wind-router/http.rs:178-186` | So sánh token qua constant-time compare (đã có `wind-security` là dependency). `str == str` short-circuit từng byte, tạo timing oracle trên `Authorization` **và** `x-wind-router-token` |
| `wind-router/protocol.rs:204` | `to_vec(&payload).unwrap_or_default()` → trả `Result`. Hash rỗng khi serialize lỗi biến mọi request thành "identical payload" → idempotency false-match (`state.rs:229`) |
| `wind-router/protocol.rs:355` | `unwrap_or_else(\|_\| "null")` → propagate. Client fail decode không biết nguyên nhân là server-side encoding |
| `wind-router/state.rs:194` | `count_non_terminal() >= max_active` là check-then-act qua 4 round-trip SQLite không transaction → N submit đồng thời đều pass bounded-queue gate. Bọc vào 1 transaction |
| `wind-router/state.rs:426,478` | `finish_*` xoá cancel token kể cả khi write bị fenced (`updated == false`). Sau đó `POST /cancel` không tìm thấy token, không abort được attempt đang chạy |
| `wind-router/production.rs:678` | `reload()` chỉ apply quota + budget, bỏ qua `service.{policy,timeout,retention}`, trả `200` + tăng revision. Operator sửa `service.dispatch.max_total_attempts` được OK rồi không có gì thay đổi |
| `wind-router/production.rs:336` | `validate_config` thiếu bound cho `service.*`. `max_total_attempts: 0` → **mọi** request fail ngay ở `router.rs:724`; `max_attempts_per_key: 0` → loại mọi key ở `router.rs:608`; `stream_idle_timeout_ms: 0` → fire ngay tick đầu ở `timeout.rs:335`. Start sạch, vỡ âm thầm |
| `wind-model/application/dispatch.rs:527`, `attempt.rs:275,282` | `let _ = consumer.on_event(...)` — `on_event` trả `Result<_, ProviderError>`. Khi terminal event là event fail (disk đầy, SSE pipe đóng) thì lỗi bị nuốt và request báo như thể đã land |
| `wind-router/http.rs:232-241` + `state.rs:177-186` | Cùng 3 check validation lặp verbatim ở 2 layer. Một bản ở `CreateRequest` là đủ |

**Ước lượng:** 3-4 ngày. **Điều kiện:** `cargo test -p wind-model -p wind-router --locked`
xanh và `cargo clippy` không warning mới.

---

## 4. Đóng invariant doc ↔ code (Phase 3)

Đây là lợi thế lớn nhất của crate này — 2 file `ARCHITECTURE.md` mô tả invariant
kèm số dòng. Hiện đang lãng phí vì nhiều dòng nói dối.

### 4.1 Sửa doc cho thành thật, **trước** khi viết test

| Claim sai | Thực tế | Hành động |
|---|---|---|
| `wind-model/ARCHITECTURE.md:69` "mọi file production ≤ 700 LOC" | `static_catalog.rs` 898, `health.rs` 782. `tests/architecture/file_size.rs:65-67` chỉ *warn* ở dải 701-1000, và không file nào trong `architecture-debt.toml` | Sửa thành "≤ 1000, trừ file liệt kê trong `architecture-debt.toml`"; thêm 2 file vào debt |
| `wind-model/ARCHITECTURE.md:64-65` "domain/ports không import outer layer — enforced bởi `module_boundaries.rs`" | `OUTER_LAYERS` = `["execution","completion","termination","verification","recovery","cancellation","facade","adapters","platform"]`. Không chứa `catalog`/`routing`/`streaming`/`application`. Import sai sẽ **pass** | Thêm 4 layer vào `OUTER_LAYERS`, hoặc xoá dòng claim. Ưu tiên thêm — layer graph đã khai báo thì giữ và enforce |
| `wind-model/ARCHITECTURE.md:83` "no duplicate Error after commitment" | Sai (B3) | Sửa code, không sửa doc |
| `docs/architecture/invariant-traceability.md` | Owner ghi `wind-model-gateway` — crate đã bị xoá (theo `wind-model/ARCHITECTURE.md:70-72`). **Cả 10 invariant của router (ROUTER-01..10) không có trong bảng traceability**, chỉ nằm trong ADR-017:203-212 | Đăng ký ROUTER-01..10 + COST-01..12 + P35/P37 vào bảng traceability với case ID `INV-0NN-...` |

### 4.2 Viết test cho các invariant còn thiếu

| # | Invariant | File:line |
|---|---|---|
| 1 | `authorize` trả `Err` không mutate counter | `routing/budget.rs:122` (đã có assert trong Phase 1 B2) |
| 2 | Cancel **giữa 2 candidate** phải surface đúng 1 event terminal | `application/dispatch.rs:77` và `:316` hiện trả `Err(cancelled_error)` mà **không** gọi `surface_terminal`; `run_attempt` chỉ emit `Cancelled` khi *nó* thấy token → consumer nhận **0** event terminal |
| 3 | `builtin()` hết hạn sau `DEFAULT_PRICING_TTL_MS` | `catalog/static_catalog.rs:188` đóng dấu mọi `ModelCostEvidence` bằng `Timestamp::now_utc()` thay vì ngày quan sát thật (trong khi `Pricing.observed_at` dùng hằng `2026-09-11` ở `:181`). Mỗi lần start process là evidence "fresh" lại → TTL 7 ngày **không bao giờ hết hạn** với catalog duy nhất sản phẩm dùng. Sửa: dùng hằng ngày quan sát |
| 4 | `validate()` reject trùng `provider_model_id` | `static_catalog.rs:695-699` dedup `model:{id}` + `alias:{alias}` nhưng không dedup `provider_model_id`, trong khi `ModelRecord::matches` resolve theo nó. Hai provider cùng id → `resolve()` trả thứ tự `Vec` |
| 5 | Consumer `on_event` trả `Err` ở terminal event phải được báo | `attempt.rs:275,282`, `dispatch.rs:527` |
| 6 | Same-route retry sau khi **worker khác** set cooldown phải bị chặn | `dispatch.rs:149` đánh giá health **ngoài** retry loop → retry vào cooldown mà `ProviderHealthStore` chia sẻ (`store.rs:70-77`) tồn tại chính để chặn. Làm yếu invariant "P35: never hammer a provider" |
| 7 | `first_token_timeout_ms` fire được khi provider gửi `Started` rồi im | `attempt.rs:122-123` set `saw_activity = true` cho **mọi** event kể cả `Started`, shadow `assembler.saw_activity()` (assembler.rs:163 loại `Started`). Provider gửi `Started` rồi im sẽ chờ `idle_timeout_ms` 60s thay vì `first_token_timeout_ms` 30s |
| 8 | `ChannelSink::send_terminal_error` check cancel | `attempt.rs:326` loop `try_send` + `sleep(2ms)` không check cancel (khác `send` ở `:306`). Busy-spin vô hạn trên worker thread |
| 9 | `module_boundaries.rs` enforce đúng layer graph | mục 4.1 |
| 10 | Pool wait do **concurrency** phải không busy-poll | `pool.rs:466` `record_wait(&mut waiting, now, Concurrency)` giữ **minimum** → candidate chỉ bị giới hạn concurrency che mất key đang cooling 10 phút, `next_eligible == now`. `router.rs:647-694` → `wait_for_pool_change` 25ms + 2 SQLite write. Với `max_pending_requests: 256` là ~256 task × 40Hz |

**Ước lượng:** 1 tuần. **Điều kiện:** mỗi dòng trong bảng invariant của cả 2 file
`ARCHITECTURE.md` có ít nhất một test name tương ứng. Dòng nào không có test thì
sửa doc, đừng để doc nói dối.

---

## 5. Hạ tầng lưu trữ (Phase 4)

Vì Q2 = sắp launch và Q3 = nhiều process, phần này **không phải để dọn code mà để
chịu tải thật.**

| # | Việc | Vị trí | Vì sao |
|---|---|---|---|
| H1 | Index `router_requests(state)` | `persistence/schema.rs:10-31` | Hiện chỉ có PK + `idx_router_requests_idempotency`. `count_non_terminal()` filter `state NOT IN (...)` → **full scan**, gọi từ **mỗi** submit (`state.rs:194`) **và** **mỗi** `/metrics` scrape (`http.rs:409`) |
| H2 | `prune_terminal` chia lô | `persistence.rs:776-816` | 3N DELETE (`router_events` + `router_attempts` + `router_requests`), không `LIMIT`, ids materialize hết, tất cả trong **một** write transaction giữ connection dùng chung. Với `max_terminal_requests: 50_000` mặc định là 150.000 statement chặn mọi thao tác store khác — và với Q3, chặn cả budget reserve của peer process. `main.rs:152` chại mỗi giờ. Chia 500/batch |
| H3 | Tách budget journal khỏi request store | `budget_journal.rs:69`, `production.rs:636` | `unwrap_or_else(\|db_path\| db_path.to_path_buf())` → **mặc định cùng file** với `RequestStore`. `reserve()` mở `BEGIN IMMEDIATE` + busy-timeout 5s, được gọi **trong async context** (`router.rs:540` → `budget.rs:398`). Một prune transaction dài chặn mọi budget reservation tới 5s trên tokio worker thread. Cho journal file riêng hoặc `spawn_blocking` |
| H4 | `Reservation::settle` không set settled trước khi ghi | `budget.rs:506-525` | `self.settled = true` chạy **trước** `journal.settle(...)`. Journal fail → `eprintln` + `return`, các dòng 530-536 bị skip → entry `holds` kẹt vĩnh viễn, `snapshot().inflight` không bao giờ giảm, và vì `settled == true` nên `Drop` (`:572`) cũng skip `mark_unknown`. Một lỗi SQLite tạm thời ghim vĩnh viễn một slot |
| 5 | Hoàn `unresolved` budget | `budget.rs:577`, `budget_journal.rs:219` | `Drop` giữ trần `reserved_usd + retry_usd`. `BudgetHold::settle` chỉ ghi cost khi provider báo (`budget.rs:683`); `cost_usd == None` → hold thành `Unknown` ở trần. **Không gì bao giờ gỡ** — DELETE duy nhất trong journal là re-reserve cùng `reservation_id` (`:126`), `prune_terminal` không chạm `router_budget_reservations`. Mọi request không có cost vĩnh viễn tiêu budget → `cap_usd: 20` chết dần, phải xoá ledger mới sống lại. Cần policy hoàn theo tuổi, hoặc tính lại từ usage table sau delay |
| H5 | Hoàn `unresolved` budget | `budget.rs:577`, `budget_journal.rs:219` | `Drop` giữ trần `reserved_usd + retry_usd`. `BudgetHold::settle` chỉ ghi cost khi provider báo (`budget.rs:683`); `cost_usd == None` → hold thành `Unknown` ở trần. **Không gì bao giờ gỡ** — DELETE duy nhất trong journal là re-reserve cùng `reservation_id` (`:126`), `prune_terminal` không chạm `router_budget_reservations`. Mọi request không có cost vĩnh viễn tiêu budget → `cap_usd: 20` chết dần, phải xoá ledger mới sống lại. Cần policy hoàn theo tuổi, hoặc tính lại từ usage table sau delay |
| H8 | Journal lease/heartbeat cho budget (nợ từ B6) | `budget_journal.rs:346` | Đã sửa `load()` thành owner-checked (`generation != ours`), nhưng bảng không có liveness ⇒ router thứ hai boot vẫn reclaim hold của router thứ nhất **đang chạy**. Ghi heartbeat lên `generation` ngay trong transaction `reserve()` sẵn có (không cần thread nền), chỉ reclaim generation không có heartbeat. Quyết định 2026-09-26: để Phase 4 |
| H6 | `recover()` phân trang | `state.rs:606,643,663` | 3 lần `list_by_state(Running\|WaitingRetry\|Queued)`, mỗi lần collect full `Vec<StoredRequest>` **kèm `payload_json` + `final_response_json`** trước khi sweep. `resumable` không giới hạn. Trên store lớn là allocation vài trăm MB lúc startup |
| H7 | Audit log có giới hạn | `pool.rs:270`, `:230` | `audit: Mutex<Vec<CredentialAuditEvent>>`, mọi acquire/release/rate-limit/auth-failure đều push, không bao giờ trim. `audit_events()` (`:368`) chỉ được test gọi. Tăng đơn điệu suốt vòng đời process |

**Ước lượng:** 3-4 ngày. **Điều kiện:** load test với `max_pending_requests: 256`
và `max_terminal_requests: 50_000` — `/metrics` scrape không được full scan,
`prune_terminal` không giữ write lock quá 50ms, và 2 process chạy song song không
đánh giá lẫn budget của nhau.

---

## 6. Tính năng lấy từ 9router (Phase 5)

Nguồn tham khảo: `open-sse/services/accountFallback.js` và
`docs/ARCHITECTURE.md` của `decolua/9router` (29.7k star, Next.js).

### 6.1 Đối chiếu: 9router thắng ở đâu

| Ý | 9router | WindAgent hiện tại |
|---|---|---|
| Cooldown granularity | Per `(account, model)` — `modelLock_${model}` | Per key + per quota-group, **không per model**. Một model bị rate-limit giết cả key |
| Backoff | `backoffLevel` số nguyên **persist**, `base * 2^(level-1)` cap 4 phút, **reset 0 khi success** | `cooldown_until_utc` phẳng, không có level |
| Lỗi 4xx lạ | `shouldFallback=false, cooldownMs=0` — không cool account vì lỗi của chính request | `classify_failure` → terminal. Cùng hướng, ít tinh vi hơn |
| Quota theo gói | Theo dõi quota còn lại + thời điểm reset | **Không có khái niệm quota window** |
| Usage thiếu | Ước lượng | `UNKNOWN` (I14) |

WindAgent thắng ở: typed failure taxonomy thay vì so khớp string, durable
lifecycle, crash recovery, secret hygiene. **Không lấy** dashboard, cloud sync,
OAuth, MITM — đó là product khác.

### 6.2 Cooldown per `(key, model)` + persistent backoff level

Áp dụng trực tiếp. Key: thêm `model_id` vào khóa group trong `PoolState::groups`,
và thêm `backoff_level: u8` vào `KeyState`/`GroupState`.

- `record_rate_limit(key, model, retry_after)` → tăng `backoff_level`, set
  `cooldown_until = now + min(base * 2^(level-1), max)`
- `record_success` → `backoff_level = 0` **và** chỉ xoá cooldown của đúng `(key, model)`
  đó, không đụng group (sửa luôn B5 theo hướng đúng)
- `acquire` ưu tiên group còn nhiều quota window nhất

Ước lượng: 2-3 ngày. **Cần test:** 2 model trên cùng 1 key, model A 429 → key
vẫn phục vụ model B.

### 6.3 Usage estimation — **phá invariant I14, cần ràng buộc an toàn**

Q6 chọn ước lượng như 9router. Đây là thay đổi semantics của budget gate, làm
đúng cách:

**Cho phép:** ước lượng để **báo cáo** (dashboard, usage table, CLI) và để
**USD budget** `wind-router/budget.rs`.

**Không cho phép:** ước lượng **không được tin** ở bất kỳ đâu liên quan quyền
truy cập paid. Kiểm chứng điểm này trước khi code:
`routing/access.rs` + `domain/pricing.rs` lấy `cost_class` từ **catalog**
(`pricing_cost_class`), **không** lấy từ usage → cổng paid **đã** độc lập với
estimation. Giữ nguyên tính chất đó và test nó lại.

Ba ràng buộc bắt buộc:
1. `cost_source = Estimated` bắt buộc (hiện `Usage` đã có trường này — dùng lại,
   không thêm enum mới)
2. **Không bao giờ** bịa `0` — nếu không ước lượng được thì vẫn `UNKNOWN`
3. `check_budget` phải chấp nhận sai số → tài liệu hoá là **best-effort**, và
   `settle` dựa trên ước lượng phải đánh dấu reservation là unresolved để H5 xử lý

Công thức rẻ nhất, không thêm dependency tokenizer: output = `ceil(chars / 4)` từ
text **đã stream** (ta tự đếm được), input = `ceil(chars / 4)` từ request đã
serialize. Ghi ceiling:

```rust
// ponytail: char/4 heuristic, sai ~15% với tiếng Anh, ~40% với CJK.
// Nâng lên tokenizer thật khi sai số budget làm quyết định tài chính.
```

**Sửa I14 trong doc, không sửa ngầm:** `domain/response.rs` +
`wind-model/ARCHITECTURE.md:88` phải ghi rõ "missing usage là `Estimated` hoặc
`UNKNOWN`, không bao giờ `0`".

Ước lượng: 1-2 ngày.

### 6.4 Quota window theo gói (Q5 — phần lớn nhất của Phase 5)

Đây là gap chức năng lớn nhất. Khác biệt cốt lõi với cooldown: **cooldown là phản
ứng** sau 429, **quota window là dự đoán trước** — "key này còn 3h trong window
5h và đã dùng 40%".

Thiết kế rẻ nhất, theo hướng config chứ không nhét vào catalog (`static_catalog.rs`
đã 898 LOC và gõ tay):

```toml
# trong WIND_ROUTER_CONFIG, theo credential hoặc quota_group
[quota_groups.home]
window_seconds   = 18000   # 5h, kiểu Claude subscription
token_ceiling    = 400000
resets_at_utc    = "2026-09-26T18:00:00Z"
```

- Bảng mới `router_quota_windows(group_id PK, window_seconds, token_ceiling, resets_at_utc, used_tokens, used_usd)`
- `CredentialPool::acquire` ưu tiên group còn nhiều nhất; group hết window bị loại
  **trước khi** dispatch, không tốn attempt budget
- Hết window **tất cả** group → trả `PoolError::QuotaExhausted { resets_at }` thay
  vì `RateLimitExhausted`, để CLI in kiểu **"quota resets after 2h 30m"**
- `admin.rs` thêm endpoint đọc/ghi window (vận hành tay được)

Ước lượng: 3-4 ngày. **Cần test:** 2 group, group A hết window → traffic tự
chuyển sang group B, không mở attempt nào; window hết hạn → tự reset mà không cần
restart.

### 6.5 Reset countdown cho CLI

`wind-router/report.rs` in timestamp thô. 9router có `formatRetryAfter` trả
"reset after 2m 30s". Rẻ, và là thứ vận hành thật sự cần. 0.5 ngày.

**Ước lượng Phase 5: 7-9 ngày.**

---

## 7. Việc không làm trong kế hoạch này

| Việc | Lý do |
|---|---|
| **Phase 6 — cắt 1 trong 2 engine** | Q4 không chọn. ADR-017 §4.4 đã chốt hướng nhưng việc thực thi ảnh hưởng contract → tách kế hoạch riêng. Mục 8 chỉ chuẩn bị |
| Bỏ `wind-model` xuống dưới 700 LOC | Rủi ro cao, chưa cần cho launch |
| `async` SQLite driver thay `rusqlite` sync | Lớn, `Mutex<Connection>` hiện **không** giữ guard qua `.await` nên chưa deadlock. Chỉ là vấn đề throughput (H2/H3 đã giảm đủ) |
| Kiểm tra hằng số token (timing) ngoài loopback | `security.rs` đã từ chối non-loopback không token. Chỉ sửa cách so sánh, không mở rộng |
| Dashboard web | Không lấy từ 9router — product khác |
| Bỏ `journal_mode=WAL` | Q3 = nhiều process, WAL là bắt buộc |

---

## 8. Phase 6 — chuẩn bị (không cắt trong lần này)

Theo Q1, đích đến là ADR-017 §4.4: **Router service là tầng duy nhất sở hữu
retry/fallback/health/cooldown.** Việc chuẩn bị, **không thực thi:**

1. Viết ADR-021 (hoặc amend ADR-017) ghi rõ bảng ownership từng module
2. Đánh dấu `#[deprecated(note = "xem ADR-021 §...")]` trên
   `wind-model::{routing::budget, routing::candidate, routing::health, application::dispatch}`
3. Ghi vào `wind-model/ARCHITECTURE.md` một mục "đang chờ cắt theo ADR-021"
4. **Di chuyển trait, không di chuyển engine:** `ProviderHealthStore` hiện ở
   `routing/health/store.rs:77`, re-export ở `routing/mod.rs:23`. Vì Q3 = nhiều
   process, trait này **phải sống sót** và chuyển từ `routing/` sang `ports/`
   (trait là contract, `routing/` là implementation — đúng hướng hexagonal sẵn có).
   `SqliteProviderHealthStore` ở `wind-adapters` giữ nguyên.
5. Ước lượng phần cắt thật: ~2.100 LOC, 1 tuần, phải chạy lại toàn bộ
   `tests/model_*.rs` + `tests/router_*.rs` (13.900 LOC test sẽ phải phân bổ lại)

**Khi nào làm:** sau khi Phase 1-5 xong và test xanh. Cắt trước khi launch là
rủi ro không cần thiết; cắt sau launch thì có regression test bảo vệ.

---

## 9. Bảng tổng hợp

| Phase | Nội dung | Ngày | Phụ thuộc |
|---|---|---|---|
| 1 | 6 bug chặn + 6 test | 2-3 | Không |
| 2 | Xoá ~600 LOC chết, 12 sửa lỗi nhỏ | 3-4 | Không (sau P1) |
| 3 | Sửa 3 claim sai + 10 test invariant + đăng ký ROUTER-01..10 | 7 | P1 |
| 4 | Index, prune batching, tách journal, hoàn budget, phân trang recover | 3-4 | Không (chạy song song P2/P3 được) |
| 5 | Per-(key,model) cooldown, backoff level, usage estimation, quota window, CLI countdown | 7-9 | P1 (B5), P4 (H5) |
| 6 | ADR + đánh dấu deprecation. **Không cắt** | 1 | P1-5 xanh |
| | **Tổng** | **~5 tuần** | |

### Thứ tự đề xuất

1. **Tuần 1:** Phase 1 + bắt đầu Phase 2. Phase 1 giải quyết 6 bug thật, trong đó
   B1 và B6 là bug làm hỏng hệ thống (provider brick vĩnh viễn; budget enforcement
   hỏng mỗi lần restart khi đang chạy nhiều process).
2. **Tuần 2:** Phase 3 (đóng invariant). Đây là phần biến tài liệu tốt nhất của
   dự án thành bằng chứng thật.
3. **Tuần 3:** Phase 4 (hạ tầng). Song song được với tuần 4 nếu tiện.
4. **Tuần 4-5:** Phase 5. Tách 6.3 (estimation, độc lập) khỏi 6.4 (quota window,
   lớn nhất) nếu cần nhảng trước launch.
5. **Sau launch:** Phase 6 thực thi.

### Điều kiện nghiệm thu chung, mỗi phase

```
cargo test -p wind-model -p wind-router --locked     # xanh
cargo clippy -p wind-model -p wind-router --all-targets   # không warning mới
```

Và: **mọi dòng trong bảng invariant của `wind-router/ARCHITECTURE.md` +
`wind-model/ARCHITECTURE.md` có ít nhất một test name tương ứng.** Dòng nào chưa
có test thì sửa doc. Đừng để doc nói dối — đó là tài sản lớn nhất của capability
này.

---

## 10. Phụ lục — test gap sau Phase 1-5

Từ lúc rà soát, các invariant sau **hiện không có test nào**. Phase 1-5 chưa
phủ hết thì ghi vào backlog:

1. Stale probe lease `Drop` chạy **sau** khi probe kế nhiệm đã được cấp.
   `router_quota_pool.rs:398` dùng `std::mem::forget(probe)` — đúng cái ordering
   **duy nhất không** trigger bug. Đây là biến thể của B1 ở tầng `wind-router`
2. Shared quota group có một key bị rate-limit **và** một key anh em đang chạy
   song song. Mọi test shared-group hiện dùng **một** credential
3. Dispatch-queue ceiling khi N submit tranh nhau. `router_dispatch_wait.rs:878`
   chỉ check một lần reject, không assert count `<= max_pending_requests` dưới race
4. `reload()` áp dụng `service.{timeouts,dispatch,retention}`.
   `p02_quota_scope.rs:248` chỉ assert revision tăng lên 2
5. Provider không trả `cost_usd` rồi đủ request sau đó để chứng minh cap không
   hồi phục được. `p02_budget_durability.rs:114` check một transition, không
   check tích luỹ
6. `ProviderError::details_safe` bị drop/redact trước khi sang `RuntimeError`
   (hiện đúng, nhưng **do bỏ sót chứ không do cố ý** — `error.rs:389-400`)

---

## 11. Nhật ký thực thi (2026-09-26)

### Phase 1 — xong

| Bug | Trạng thái | Ghi chú thay đổi so với kế hoạch |
|---|---|---|
| B1 | Sửa | `ProviderHealthTracker::release_probe` mới. Health gate **chuyển vào trong** retry loop (nên mỗi `acquire` luôn có `record_*` hoặc release đi kèm — đóng class bug, không vá từng đường thoát). Hệ quả: credential resolve cũng nằm trong loop, và **same-route retry giờ re-check health** (đây là invariant #6 của Phase 3, đã lỡ fix sớm) |
| B2 | Sửa | Đúng như kế hoạch |
| B3 | Sửa | + `ChannelSink::send_terminal_error` check cancel (busy-spin) |
| B4 | Sửa | Validate cả map trước, `mem::take` bỏ hẳn |
| B5 | Sửa | Thêm **1 dòng** agent tự phát hiện: xoá block `group` thì `group.recovering` không còn ai xoá → thêm `group.recovering = false` vào sweep hết hạn. Không có dòng này thì group đó thành probe-lease vĩnh viễn |
| B6 | **Sửa một nửa, còn nợ** | Xem bên dưới |

**B6 — vấn đề của chính đề xuất trong kế hoạch.** Kế hoạch đề xuất
`AND generation != ?3`. Kiểm chứng bằng test: predicate đó **không** sửa được
bug mà mục 2 mô tả. `generation != generation_của_tôi` đúng với *mọi* peer, kể
cả peer đang chạy, nên router thứ hai vẫn giải phóng reservation của router thứ
nhất. Đã thử thêm một age gate (`updated_at_utc < now - grace`) thì **hỏng**:
`time_budget_ms` do client gửi và **không có bound** (`state.rs::deadline_for`
rơi về `far_future()`), nên một `Held` row hợp lệ có thể sống vô hạn — mọi grace
cố định đều có thể giải phóng hold của một request dài còn sống, và 2 test e2e
`p02_budget_crash.rs` (crash thật, process con) fail vì đòi reclaim ngay lập tức.

Kết luận: **"reclaim ngay khi boot" và "không đụng peer đang chạy" loại trừ lẫn
nhau** khi bảng không có dữ liệu liveness. Đã giữ phần đúng (ownership
generation thật, per-boot, `!=` ⇒ không bao giờ tự giải phóng reservation của
chính mình) và ghi `ponytail:` tại `budget_journal.rs` nêu rõ trần + đường nâng
cấp. **Cần quyết định:** thêm heartbeat/lease (ghi trong transaction `reserve`
sẵn có, không cần thread nền) thì đóng được, nhưng là đổi schema.

### Phase 2 — xong, 4 mục trong kế hoạch sai

Đã xoá ~390 LOC (kế hoạch ước lượng ~600) + 12 sửa lỗi nhỏ. Bốn mục **không
xoá được** vì kế hoạch sai, không phải vì khó:

| Mục | Kế hoạch nói | Thực tế |
|---|---|---|
| `BudgetLedger::available_usd` | 0 caller | **Sống**: `tests/system/wp02_provider_cost.rs:212` gọi nó |
| `UnknownCostPolicy` | enum 1 biến thể, chết | **Sống, là config surface**: parse `access.unknown_model_policy` ở `production.rs:199` với `deny_unknown_fields`, và ở `wind-platform/.../provider/mod.rs:82` (parser thứ hai, độc lập). 10 file config trong repo set key này → xoá làm chúng **không load được**. Xoá = migration, không phải dọn code chết |
| `CredentialPool::group_snapshot` | 0 caller | **Sống trong test**: caller duy nhất là test B5 của Phase 1, dùng nó để *quan sát* trạng thái group. Xoá thì mất đúng cái assertion bắt bug B5 |
| `router.rs` `unreachable!()` | thay bằng `_ => return Ok(())` | **Không an toàn**: `DispatchCompletion::Abandoned` phải được xử lý; wildcard sẽ để request non-terminal vĩnh viễn + rò budget hold + rò lease. Nó guard một invariant thật, không phải để thoả exhaustiveness |

Thêm 2 phát hiện cùng loại, chưa xử lý (cần owner đủ rộng):
- `ProviderInstanceConfig::max_output_tokens` và `GatewayConfig::default_instance_id`:
  write-only thật, nhưng có **12 construction site** mà 11 nằm ngoài 2 crate này.
- `service.dispatch.retry_max_attempts`: knob thứ 4 write-only — tầng router dùng
  `max_total_attempts`, không đọc `policy.retry.max_attempts`.
- `validate_config` thiếu bound: kế hoạch nêu 3 knob, thực tế **11** knob `service.*`
  có cùng kiểu hỏng (0 ⇒ mọi request fail / mọi key bị loại / không bao giờ prune).
  Đã bound cả 11 + test từng knob. `min_viable_attempt_budget_ms: 0` là hợp lệ
  ("no minimum") nên cố ý không bound.

### Quyết định đã chốt sau Phase 2 (2026-09-26)

| Việc | Quyết định |
|---|---|
| B6 lease/heartbeat (heartbeat trong transaction `reserve()`, đổi schema) | **Để Phase 4** (thành H8). Phase 1 giữ `ponytail:` tại `budget_journal.rs` nêu trần + đường nâng cấp |
| `UnknownCostPolicy`, `max_output_tokens`, `default_instance_id` | **Ghi backlog, không làm** trong kế hoạch này. Cả 3 đều là config surface / fan-out ngoài 2 crate; xoá là migration, không phải dọn code |
| Nhịp thực thi | Phase 3 → 4 → 5 liên tục, tự quyết các điểm còn lại |

### Backlog mới (thêm vào mục 10)

7. `UnknownCostPolicy` (`domain/access.rs:169-191`): 1 biến thể nhưng là **config
   surface sống** — `production.rs:199` + `wind-platform/.../provider/mod.rs:82`
   (parser thứ hai) đều `deny_unknown_fields`, 10 config file trong repo set key
   `access.unknown_model_policy`. Xoá = migration config.
8. `ProviderInstanceConfig::max_output_tokens` + `GatewayConfig::default_instance_id`:
   write-only thật, 12 construction site, 11 ngoài 2 crate.
9. `service.dispatch.retry_max_attempts`: knob thứ 4 write-only — tầng router
   dùng `max_total_attempts`, `policy.retry.max_attempts` không ai đọc.
10. `validate_config` bound cho `gateway.*` / `quota.*` / `budget.max_inflight`
    (cùng kiểu với 11 knob `service.*` đã bound): `gateway.max_concurrent_requests: 0`
    ⇒ mọi acquire timeout; `budget.max_inflight: 0` ⇒ mọi reservation bị từ chối.
11. `wind-model/README.md:31` còn trỏ tới `src/catalog/google_quota.rs` đã xoá.
12. `ModelAccessSkipReason::PaidDeferredUntilFreeExhausted` giờ không còn
    construction site nào (block "paid deferred" chết ở Phase 2 đã xoá nó) —
    vocabulary chết.

```
cargo test -p wind-model -p wind-router --locked   # 334 passed, 3 ignored, 31 suites
cargo clippy -p wind-model -p wind-router --all-targets --locked   # 0 error, 10 warning (đều pre-existing)
cargo check --workspace --all-targets --locked     # 0 error, 37 crates
```

### Mục 3.2 đã xong ở Phase 1

`let _ = consumer.on_event(...)` (`dispatch.rs:527`, `attempt.rs:275,282`) đã sửa
trong Phase 1: terminal event giao hỏng giờ ra `tracing::error!` thay vì biến mất.

### Phase 3 — xong, và phát hiện 1 blocker launch

Đóng invariant #2, #3, #4, #7, #10 bằng code + test; #1, #5, #6, #8 đã có test từ
Phase 1. Ba claim sai trong doc đã sửa (file-size, layer boundary, debt list). 26
invariant (ROUTER-01..10, COST-01..12, P35, P37) đã đăng ký vào
`docs/architecture/invariant-traceability.md`, trong đó **3 invariant được đánh
dấu "chưa phủ"** thay vì bịa test: ROUTER-03, ROUTER-04, COST-05.

**Blocker launch — snapshot giá của catalog đã hết hạn.** Invariant #3 nói đúng:
`builtin()` đóng dấu evidence bằng `Timestamp::now_utc()` nên TTL 7 ngày không
bao giờ hết hạn. Sửa thành ngày quan sát thật (`2026-09-11`) ⇒ hôm nay
2026-09-26 đã **15 ngày > 7 ngày** ⇒ mọi model thành `Unknown` cost ⇒ FREE_ONLY
chặn **mọi** dispatch. Policy fail-closed đang chạy đúng lần đầu.

- Đây **không phải hồi quy**, đây là data task: xác minh lại giá rồi bump
  `observed` tại `static_catalog.rs:181`.
- **Không** sửa bằng cách nới TTL hay đặt lại evidence — đó là đặt lại nói dối.
- Suite test đã tách khỏi tuổi dữ liệu (`with_pricing_ttl_ms(None)` trong
  `wind-model`, `pricing_ttl_ms` rõ ràng trong fixture `wind-router`). Trước đó 45
  test phụ thuộc tuổi dữ liệu và sẽ vỡ mỗi khi snapshot già đi — một test bug tiềm
  ẩn mà chính việc sửa lỗi lộ ra.

**Hai việc phát sinh, chuyển Phase 4:**

| # | Việc | Vì sao |
|---|---|---|
| H9 | Request parked bị **drop âm thầm** khi notify đánh thức sớm hơn deadline báo | `router.rs:688` + `persistence.rs:721`: `activate_ready` trả false ⇒ `return Ok(())`, không gì re-drive request. Trước Phase 3 lỗi này chỉ xảy ra với wait thuần cooldown; sau khi sửa #10 nó cũng xảy ra khi wait trộn cooldown + concurrency. Request biến mất không vết |
| — | `ports/ → catalog/` | Đề xuất của kế hoạch (4 layer vào `OUTER_LAYERS` chung) **quá chặt**: graph khai báo là `domain <- catalog <- ports`, nên `ports → catalog` hợp lệ. Đã làm rule **per-layer** (`LAYER_EDGES`) + sửa doc, thay vì nới rule |

### Phase 4 — xong (H1–H9)

| # | Kết quả |
|---|---|
| H1 | Index `router_requests(state, request_id)`. `ensure_state_index()` kiểm `PRAGMA index_info` và recreate khi cột lệch — nếu không thì `IF NOT EXISTS` trên DB cũ là **no-op im lặng**. Plan dự đoán "index search" cho `NOT IN` là **không đạt được**: SQLite luôn nói `SCAN` với `NOT IN` hằng, nên test assert thứ thật là covering index + không có sort |
| H2 | `prune_terminal` chia lô 500 id / transaction. Id chọn trước trên read-only pass, **không** giữ write lock khi xoá |
| H3 | Journal budget có file riêng (`.wind/router.budget.db`) + `carry_over_legacy_reservations` tự chuyển reservation cũ, không cần thao tác của operator |
| H4 | `settle` ghi journal **trước**, set `settled` sau. Sai thứ tự cũ để lại durable `Settled` sau một hold trong RAM mà không ai quay lại ⇒ mất cost đã quan sát |
| H5 | Hoàn `unresolved` theo tuổi (1h) + guard heartbeat. Chọn (a) vì (b) — tính lại từ usage table — **không giải quyết được** đúng quần thể bị rò: provider không báo cost thì usage table không có dòng |
| H6 | Sweep recovery phân trang keyset, `RECOVERY_PAGE = 256`. `list_by_state` bị xoá (hết caller). Thêm lỗi thật: **mỗi request `Running` bị push vào `resumable` 2 lần** (72 request → 96 entry) vì pass 1 requeue sang `Queued` rồi pass 3 quét lại; sửa bằng `BTreeMap` nên không pass nào push lại được nữa |
| H7 | Audit log thành ring 4096 + `audit_dropped()` để truncation **quan sát được** |
| H8 | Lease/heartbeat: bảng `router_budget_generations`, ghi trong transaction `reserve()` sẵn có (không thread nền), grace 15 phút. `load()` chỉ reclaim generation im lặng |
| H9 | **Root cause**: `expire_with` cancel token **kể cả khi write bị fenced** ⇒ kéo runner ra khỏi wait mà không expire gì; runner thấy request vẫn parked, `activate_ready` false, và **bỏ rơi**. Sửa cả hai: chỉ writer thật mới được đánh thứt, và `activate_ready == false` giờ re-drive thay vì `return Ok(())` |

### Phase 5 — xong (6.2–6.5)

- **6.2** cooldown per `(key, model)` + `backoff_level` leo thang (`base * 2^(level-1)`, cap 300s). **Phải nối wiring** — agent giữ signature cũ nên tính năng nằm im; đã nối `record_rate_limit_for_model` / `record_success_for_model` và phát hiện xung đột thật: 429 theo model **không** cool group là phá invariant P02 (shared scope). Quota của provider là per **(account, model)** ⇒ group cũng cần cooldown **theo model**. Đã thêm `GroupState.models` + test.
- **6.3** ước lượng `ceil(chars/4)`, đếm ngay trong assembler nên không thể lệch với cái đã forward. `cost_source = Estimated` tái dùng enum sẵn có. **Không bao giờ bịa 0**: stream rỗng ⇒ `UNKNOWN`. Quan trọng nhất: `settle` nay nhận `&Usage` chứ không phải `Option<f64>` — `Option` không mang provenance, nên estimate đã settle như chi phí thật. `reported_cost_usd()` từ chối estimate ⇒ đi vào `mark_unknown` và H5 sở hữu việc hoàn. Kiểm chứng: cổng paid đọc **catalog**, không đọc usage (test riêng).
- **6.4** quota window: bảng `router_quota_windows`, admin endpoint, reload được, hết window thì loại group **trước dispatch** (0 attempt). Ước lượng **loại khỏi** `used_tokens` — estimate lệch 40% với CJK sẽ cấp quota mà operator không cho.
- **6.5** `format_retry_after`: `in 45s` / `in 1m 30s` / `in 1d 1h`, hết hạn ⇒ `now`, giữ nguyên `retry_after_ms` gốc để vẫn grep được.

### Trạng thái kiểm định (sau Phase 5)

```
cargo test -p wind-model -p wind-router --locked   # 438 passed, 3 ignored, 44 suites
cargo test -p wind-architecture-tests --locked     # 17 passed, 9 suites
cargo clippy -p wind-model -p wind-router --all-targets --locked   # 0 error, 8 warning (đều pre-existing)
```

### Việc còn lại, đã ghi backlog

Ngoài mục 10 và mục 11, các việc này **phát sinh khi thực thi** và chưa làm:

| # | Việc | Vì sao chưa làm |
|---|---|---|
| 13 | **Re-verify giá của catalog** (`static_catalog.rs:181`) | Blocker launch, cần người xác minh giá thật rồi bump `observed`. Không phải việc code |
| 14 | ~~`record_auth_failure` xoá cooldown~~ | **Đã đóng** — xem bảng Phase 6 |
| 15 | ~~so sánh timestamp TEXT sai thứ tự~~ | **Đã đóng** — xem bảng Phase 6 |
| 16 | ~~backoff path bỏ rơi khi cancelled~~ | **Đã đóng** (không còn defect, đã bù test e2e) — xem bảng Phase 6 |
| 17 | `format_retry_after` chưa export ở `lib.rs` | Đã reachable qua `wind_router::report::`; chỉ là 1 dòng |
| 18 | `pool.rs` 988/1000, `state.rs` 994/1000, `budget.rs` 983/1000 — hết chỗ | Đã ghi vào `architecture-debt.toml`; thay đổi tới phải tách module (`pool/select.rs` đã mới hấp thụ được state + hằng của cooldown) |
| 19 | 2 file của session khác từng vượt 1000 LOC | Session đó đã tự sửa; gate hiện xanh |

### Phase 6 — 3 bug backlog đã đóng

| Bug | Kết quả |
|---|---|
| 14 — `record_auth_failure` xoá cooldown của chính key | Xoá `key.models.clear()`. **401 ≠ 429**: quarantine và cooldown là hai trục độc lập, một cái xoá cái kia là mất thông tin. `git show` xác nhận đây là hệ quả cơ học của việc chuyển sang per-model state, không phải quyết định có chủ ý. Agent cũng chỉ ra phần "mất probe" **không** reachable (group mirror che), phần thật sự mất là **escalation** |
| 15 — so sánh timestamp TEXT sai thứ tự | Root cause ở kernel: `to_rfc3339_utc` cắt số 0 ở fractional part nên lexicographic ≠ chronological. Đo blast radius: root fix hỏng **5 test** ở 4 crate và còn **~20 store** khác cần migrate cùng lúc ⇒ không deliver được đúng trong scope này. Chọn fix cục bộ: `ts_order_key()` chuẩn hoá trong SQL cả cột lẫn tham số, áp được cho file cũ lẫn mới ⇒ **không cần migration**, tốt hơn root fix. Đã dùng cho cả `budget_journal.rs` |
| 16 — backoff path | **Không còn defect**: cả 3 điểm cancel (trước `schedule_retry`, trong `sleep_backoff`, sau đó) đều về tới trạng thái terminal. Bổ sung e2e test. Còn 1 điểm mềm: `router.rs:584` vẫn `return Ok(())` khi token bị set mà không có write terminal — **không còn producer nào trong cây**, và sửa cần `runner_support.rs` |

### Bug thứ 4, phát hiện khi đóng 3 bug trên

`GroupState.models[*].recovering` được set khi 429 nhưng **không gì xoá** —
`apply_success` chỉ gỡ entry của key. Nên một lần 429 là model đó bị probe-gate
**vĩnh viễn**: mọi dispatch sau bị xếp hàng sau một probe lease mới. Sửa: nó là
one-shot, chính lần dispatch hậu-cooldown tiêu nó — **không cho phép** xoá bằng
success, làm vậy là B5 quay lại. Test:
`the_shared_group_probe_is_a_one_shot_and_does_not_gate_the_model_forever`.
