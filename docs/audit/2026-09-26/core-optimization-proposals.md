# Đề xuất tối ưu `core/` — WindAgent

> **Ngày:** 2026-09-26 · **Phạm vi:** `core/kernel/wind-kernel`, `core/protocol/wind-protocol`
> (~3.900 LOC, 20 file Rust)
> **Phương pháp:** 36 sub-agent — 8 đọc sâu theo cụm file → 4 phân tích xuyên cụm
> → 24 verify đối kháng (12 finding × 2 lens: *refute* + *blast-radius thực tế*).
> Kết quả thô: **115 finding → 87 vị trí độc nhất** sau dedupe.

## 0. Cách đọc mức độ tin cậy

Không phải finding nào từ agent cũu đáng tin tuyệt đối. Bảng dưới phân biệt:

| Nhãn | Ý nghĩa |
|---|---|
| ✅ **Đã kiểm chứng** | Tôi tự mở file đọc lại và xác nhận |
| 🔻 **Đã hạ severity** | Adversarial verify phát hiện phóng đại; mức ghi là mức đã hiệu chỉnh |
| ⚠️ **Chưa verify** | Chỉ có 1 agent đề xuất, chưa qua đối kháng — cần đọc code trước khi làm |

**Nguyên tắc đã áp dụng:** finding nào tôi không tự kiểm chứng thì đánh dấu ⚠️ và
không đưa vào kế hoạch thực thi. Có 4 claim bị **bác hoàn toàn** — xem §5.

---

## 1. ĐÃ THỰC HIỆN (Tầng 1)

### S1 · Sửa regex ID sinh schema — `schema.rs:269` ✅

**Lỗi:** `format!("^{{}}{{1,{max_body}}}}$", regex_escape(prefix))` tạo ra
`^ses_{1,124}$`. Trong regex, `{1,124}` là quantifier bám vào **ký tự literal
đứng trước nó** — tức dấu `_` cuối prefix. Nghĩa là pattern chỉ khớp
`"ses" + 1..124 dấu gạch dưới`.

**Hậu quả:** `ids.schema.json` là hợp đồng ID công khai. Validator ngoài Rust sẽ
**từ chối 100% ID hợp lệ**, trong khi `wind_kernel::validate_id` vẫn chấp nhận.

**Sửa:** thêm character class khớp đúng alphabet của `validate_id` (identity.rs:50-54):

```rust
"pattern": format!("^{}[A-Za-z0-9_-]{{1,{max_body}}}$", regex_escape(prefix)),
```

**Verify:** 17/17 def regenerate · 7/7 ca kiểm chứng ngữ nghĩa bằng regex engine thật
(`ses_01J8Z5C9K2` ✓, `ses_` ✗, `ses___` ✓, `req-abc123` ✓, ký tự path ✗).

### S2 · Vá lỗ hổng gate — `schema_drift.rs` + Python `T07` ✅

**Lỗi:** test cũ chỉ assert `pattern.starts_with("^ses_")` — thỏa mãn **cả pattern hỏng**.

**Sửa:**
1. Thay bằng pin chính xác toàn bộ pattern + `minLength`/`maxLength`, dựng độc lập
   từ generator (không tái sử dụng `regex_escape` của crate).
2. Thêm `ids.schema.json` vào `SCHEMA_FILES` của `schemas/tests/conftest.py`.
3. Thêm test `T07` dùng `jsonschema` thật — validate 7 ca biên cho **mọi** def.

**Verify gate không rỗng:** cố tình cấy lại pattern cũ → T07 fail, báo đúng 17/17 def
thiếu character class. Đây là bằng chứng gate thật sự bắt được lỗi.

### S3 · `MAX_MESSAGE_SAFE_LEN` — `error.rs:441` ✅

**Lỗi:** chỉ `debug_assert!` → release build và mọi đường `Deserialize` đều bypass,
`RuntimeError` serialize ra vi phạm chính schema do crate này sinh.

**Sửa:** chuẩn hóa **total**, không panic, không phụ thuộc build profile:
- rỗng → fallback `code.as_str()` (thoả `minLength: 1`)
- dài → cắt theo **code point**, không theo byte (JSON Schema đếm ký tự, không đếm byte)

**Quyết định thiết kế:** bỏ `debug_assert!` thay vì giữ. Một hàm chuẩn hóa có thể
panic thì không phải chuẩn hóa, và trước đây hợp đồng lỗi **phụ thuộc cách compile**.

### S4 · `causation_id` untyped → `Option<CommandId>` ✅

**Lỗi:** `Option<String>` ở `CommandEnvelope`, `EventEnvelope`, `EventDraft` — né
hoàn toàn `validate_id`, ngay cạnh `correlation_id` đã typed. Ở lớp DB, `EventRow`
cũng thô `Option<String>` trong khi `event_id`/`session_id`/`correlation_id` đều
đã qua `corrupt()`.

**Sửa:** typed ở cả 4 chỗ + validate lúc đọc DB theo đúng pattern của anh em.

**Sai sót đã tự phát hiện:** ban đầu chọn `CorrelationId`; test fixture bắt được —
`event-envelope.valid.json` dùng `cmd_...`, nghĩa là causation trỏ về **command**.
Đã sửa sang `CommandId`.

**Blast radius đo được:** 7 call site, tất cả đặt `None`. `with_causation` là dead API.

---

## 2. CẦN BẠN XÁC NHẬN (bị chặn bởi permission)

Subagent trong lúc audit đã để lại 2 vết trong repo. Tôi **không** tự xóa/revert
vì cần bạn chỉ đích danh:

| File | Vấn đề | Bằng chứng |
|---|---|---|
| `core/kernel/wind-kernel/src/identity.rs` | **+15 dòng chưa được phép** — thêm `ModelId`, `ApprovalId`, `WorkspaceAuthority` | `core/` không có trong git status lúc đầu phiên (list đi `config/` → `docs/`); mtime 15:29 nằm giữa cửa sổ workflow (15:02→15:31) |
| `core/protocol/wind-protocol/tests/__blast_probe.rs` | Scratch file untracked — **đang làm `cargo test -p wind-protocol` fail compile** (E0599) | Nội dung là probe test in ra JSON, không phải code dự án |

Cách dọn:

```bash
git checkout -- core/kernel/wind-kernel/src/identity.rs
rm core/protocol/wind-protocol/tests/__blast_probe.rs
```

Một subagent còn **đề xuất xoá 6 file** — tôi không thực hiện, không có file nào bị xoá.

---

## 3. ĐỀ XUẤT CHƯA THỰC HIỆN

### 3.1 Tầng 2 — Safety (effort M, cần duyệt từng thay đổi)

| # | Đề xuất | File | Tin cậy | Effort |
|---|---|---|---|---|
| S-1 | `message_safe` mang **đường dẫn tuyệt đối + payload thô**; toàn repo **không tồn tại hàm redaction nào**. Đây là gốc rễ của nhóm lỗi LOG-005 | `error.rs` | ⚠️ | M |
| S-2 | LOG-005 "envelope errors never echo payload content" — test chỉ che 1/6 đường, **4 đường thực sự rò secret** | `tests/contracts.rs:183` | 🔻 critical→medium | M |
| S-3 | `workspace_id` trong `session.create` chỉ validate NonEmptyString — nhận mọi chuỗi bừa | `command.rs` | ⚠️ | S |
| S-4 | `PrincipalKindValue` trang trí: `validate()` không đọc `principal.kind`. **Tôi đã kiểm chứng**: toàn repo 1 chỗ ghi, **0 chỗ đọc** → hốc trust-boundary *tiềm ẩn*, chưa khai thác được | `command.rs:113` | ✅ | S |
| S-5 | `deadline_ms` / `MAX_CONTROL_DEADLINE_MS` được validate nhưng **không thực thi** ở bất kỳ đâu | `control.rs` | ⚠️ | M |
| S-6 | `IdempotencyKey::new` chỉ chặn whitespace + `is_control()` (Unicode Cc) — chưa chặn Cf format-chars (RLO, ZWSP…) | `version.rs` | ⚠️ | S |
| S-7 | `details_safe` không giới hạn kích thước, nhận chuỗi không tin cậy từ provider, đi thẳng ra client | `error.rs` | ⚠️ | S |
| S-8 | `EventTail` / `ControlEvent` / `SnapshotWatermark` không có `validate()` và không bound `events.len()` | `control.rs` | ⚠️ | M |
| S-9 | Optional payload `control_execution` không có type rule → string âm thầm hạ một durability xuống transient | `command.rs:113` | 🔻 critical→low | S |
| S-10 | `at_turn_id` là field được allowlist nhưng **không code nào đọc** — `session.fork` âm thầm bỏ qua | `command.rs:117` | 🔻 high→low | S |

### 3.2 Tầng 3 — Cấu trúc & API

| # | Đề xuất | File | Tin cậy | Effort |
|---|---|---|---|---|
| C-1 | `string_enum!` **của chính kernel** đã làm đúng việc mà `ErrorCode`/`ErrorCategory` tự viết tay — ~60 dòng boilerplate trùng lặp | `error.rs` + `macros.rs` | ⚠️ | M |
| C-2 | `ProtocolVersion` là **dead code 42 dòng**; version check trên control-plane hot path dùng raw `u32` nên validate rời rạc | `version.rs` | ⚠️ | M |
| C-3 | `IdSource::next_id` trả `String` untyped — **mất typed-ID guarantee tại port boundary**, buộc mọi call-site `map_err` thủ công | `identity.rs` | ⚠️ | L |
| C-4 | `IdKind` chỉ có 15 variant cho 17 ID type — `RepositoryId`/`RequestId` không sinh được qua `IdSource` | `identity.rs` | ⚠️ | M |
| C-5 | Vỏ newtype-String (`new`/`as_str`/`Display`/`Serialize`/`Deserialize`) viết tay lần thứ 2 và 3 cho `IdempotencyKey`, `ResourceVersion` | `version.rs` | ⚠️ | M |
| C-6 | Bỏ alias `CancelToken` (giữ `CancellationToken`). Blast radius **đo được: 10 file** — con số 30 là đếm sai | `cancellation.rs` + `lib.rs` | ⚠️ | S–M |
| C-7 | `CommandKind::is_mutating()` là `const fn` **bỏ qua receiver**, luôn trả `true` | `command.rs` | ⚠️ | S |
| C-8 | Thêm `ControlMethod` variant mới vẫn compile nhưng lệch âm thầm giữa serde / `from_str` / schema | `control.rs` | ⚠️ | M |
| C-9 | `PayloadRule` (bảng rule theo loại) tồn tại ngay trong crate nhưng `ControlRequest` không dùng | `control.rs` | ⚠️ | M |
| C-10 | `into_result` bỏ qua field `error` khi response mang cả `result` lẫn `error`; thông báo lỗi không nhắc `error` | `control.rs` | ⚠️ | S |
| C-11 | `retention` / `max_events` không validate kiểu dữ liệu — giá trị sai bị thay bằng default thay vì reject | `control.rs` | ⚠️ | M |
| C-12 | `CommandReceipt::validate()` chỉ kiểm tra **một chiều** của ma trận disposition/result/error | `receipt.rs` | ⚠️ | S |
| C-13 | Event schema đánh dấu `session_id`/`sequence` required nhưng Rust chấp nhận event thiếu cả hai | `event.rs` | ⚠️ | S |
| C-14 | `ErrorCode::Internal` retryable=true không kiểm tra `correlation_id`, trái điều kiện ghi trong `errors.md` | `error.rs` | ⚠️ | S |
| C-15 | `CancelToken::check()` phát `RuntimeError` với `correlation_id` rỗng, vi phạm `minLength: 1` của schema | `cancellation.rs` | ⚠️ | S |
| C-16 | `Timestamp::parse` chấp nhận input không phải RFC3339 (separator tùy ý, lowercase…) | `time.rs` | ⚠️ | S |

> ⚠️ **Lưu ý về C-16:** bạn đang sửa `time.rs` song song (mtime 15:56, sau khi audit
> kết thúc). Thay đổi fixed-width 9 chữ số của bạn đã giải quyết phần "lexicographically
> sortable". Phần strictness khi parse vẫn còn nguyên — nhưng nên kiểm lại sau khi
> bạn xong để tránh xung đột.

### 3.3 Cổng gate (đang lỗi — đây là loại lỗi đắt nhất vì nó âm thầm)

| # | Đề xuất | File | Tin cậy | Effort |
|---|---|---|---|---|
| G-1 | `dependency_rules.rs` bỏ qua `[dev-dependencies]`, `[build-dependencies]`, `[target.*.dependencies]` — đường vòng kinh điển để lách purity | `dependency_rules.rs` | ⚠️ | S |
| G-2 | Allowlist `kernel_purity.rs` **không quét** `pub use` re-export, `pub static`/`pub fn`/`pub union`. `define_id!` là đường vòng hoàn toàn — thêm ID mới vẫn pass test | `identity.rs:130` | 🔻 critical→low | M |
| G-3 | **Macro depth desync**: một dấu `{` trong string literal làm vô hiệu hoá toàn bộ phần scan phía sau | `kernel_purity.rs` | ⚠️ | M |
| G-4 | `generation_is_deterministic` về mặt cấu trúc **không thể fail** — cùng process, cùng `BTreeMap`, không có tính ngẫu nhiên nào để lộ drift thứ tự | `schema_drift.rs` | ⚠️ | M |
| G-5 | Thiếu test biên: `MAX_IDEMPOTENCY_KEY_LEN`, `EventKind` segment count, `sequence` upper bound | `tests/contracts.rs` | ⚠️ | M |
| G-6 | `ErrorCategory::ALL` thiếu test completeness — thêm category mà quên cập nhật `ALL` sẽ âm thầm làm schema thiếu | `error.rs` | ⚠️ | S |
| G-7 | `control-envelope.schema.json` vẫn **không có consumer ngữ nghĩa** nào (chỉ byte-compare). `ids.schema.json` đã được S2 sửa | `schemas/tests/` | ✅ | S |

### 3.4 Hiệu năng

| # | Đề xuất | File | Tin cậy | Effort |
|---|---|---|---|---|
| P-1 | Kernel **không có primitive cancellation thân thiện async** → buộc provider layer busy-poll 20 ms | `cancellation.rs` | ⚠️ | M |
| P-2 | `Timestamp::to_rfc3339_utc` dùng `format!` 7 tham số — đo được chậm hơn 3.9–5.2× so với ghi vào buffer stack | `time.rs` | ⚠️ | M |
| P-3 | Control path serialize 2 lần: `to_value()` dựng cây `Value` trung gian rồi `to_string()` lại đi lần nữa — 2.9× | `control.rs` | ⚠️ | M |
| P-4 | `EventKind` validate grammar nhưng **không đặt length bound**, khác mọi wire string khác trong kernel | `event.rs` | ⚠️ | S |
| P-5 | Thứ tự key của cả 6 artifact phụ thuộc feature `serde_json/preserve_order` đang tắt — chưa có gì pin/khóa | `schema.rs` | ⚠️ | M |

### 3.5 Ngoài `core/` nhưng liên quan

| # | Đề xuất | File | Tin cậy |
|---|---|---|---|
| X-1 | `SystemIdSource` **không dùng CSPRNG** — ID suy đoán được từ clock + PID + counter tuần tự từ 0. `Ord` derive trên string + format biến động ⇒ thứ tự lexicographic không còn ý nghĩa thời gian | `runtime/wind-runtime/src/bootstrap/id_source.rs` | ⚠️ |
| X-2 | `receipt_from_row` **im lặng bỏ** `result` và `event_cursor` khi parse fail, rồi hardcode | `wind-adapters/src/messaging/command_runtime.rs` | ⚠️ |
| X-3 | `correlation_id` bị hardcode thành hằng số ở các đường lỗi → mất truy vết theo request | `agent/wind-agent/src/verification/runner.rs` | ⚠️ |
| X-4 | Không có `[workspace.lints]` / `[lints]` ở hai crate core — deny warnings phải truyền tay | `Cargo.toml` | ⚠️ |
| X-5 | Thư mục `target/p04r-candidate/` chứa **bản copy đầy đủ** của source — grep trùng lặp gây nhiễu kết quả audit | `target/` | ✅ |

---

## 4. Thứ tự nên làm

```text
1. Dọn repo (§2)                      — bạn xác nhận, 1 lệnh
2. S-3, S-4, S-6, S-7, S-10, C-7      — S-effort, tự chứa, không phá API
3. G-1, G-4, G-6, G-7                  — vá gate (rẻ, chặn tái phát)
4. S-1, S-2, S-5, C-8, C-9            — safety, cần duyệt
5. C-1, C-2, C-5, C-6                  — dọn trùng lặp
6. C-3, C-4                            — đổi API, blast radius lớn, cần kế hoạch riêng
```

Ưu tiên tuyệt đối cho **G-1** và **G-2**: một gate lỗi cho phép mọi vi phạm sau này lọt
qua im lặng, và trong repo này chính `define_id!` đã chứng minh điều đó.

---

## 5. Claims đã BÁC — đừng làm theo

Đây là phần quan trọng nhất để không lãng phí công sức:

| Claim của agent | Thực tế |
|---|---|
| "**Gộp error taxonomy**, `StorageError` = 664 chỗ" | ❌ Số đếm sai (đếm nhầm symbol). Adversarial verify yêu cầu loại khỏi kế hoạch |
| "`MAX_CONTROL_MESSAGE_BYTES` **chưa bao giờ** được áp dụng, đường pipe cho phép 4 MiB" | ❌ Phóng đại. `runtime/wind-runtime/src/control/server.rs:27` **đã dùng** làm `max_frame`. Severity hạ high→low |
| "Mọi artifact sinh từ generator đều mang lỗi regex" | ❌ Chỉ `ids_schema()` dùng quantifier; 5 schema còn lại sạch |
| "Schema **chấp nhận** `ses___` mà Rust kernel từ chối" | ❌ Sai. `ses___` → body `__`, và `validate_id` **cho phép** `_` trong body. Tập hợp schema-accept là tập con của Rust-accept: thuần false-reject, không có false-accept |
| "ID regex critical — ảnh hưởng mọi runtime path" | 🔻 Hạ critical→high. `ids.schema.json` không được `$ref` bởi schema nào khác; envelope chỉ validate ID dạng `{"type":"string","minLength":1}`. **Blast radius runtime = 0**, nhưng artifact công khai thì sai 100% |

---

## 6. Phụ lục — toàn bộ 87 finding

Mức độ ghi là mức **đã hiệu chỉnh** sau verify. `✗` = đã xử lý ở §1.
(2 finding là về chính file scratch của agent, đã nêu ở §2, nên không
liệt kê lại dưới đây.)

### 6.1 Đã xử lý ở §1 (5 mục)

| | Gốc | → Hiệu chỉnh | Category | Effort | Vị trí | Tiêu đề |
|---|---|---|---|---|---|---|
| X | `high` | **medium** | correctness | S | `core/kernel/wind-kernel/src/error.rs:441` | MAX_MESSAGE_SAFE_LEN chỉ là debug_assert — release build và mọi đường Deserialize đều bypass, vi phạm errors.schema.json maxLength:512 |
| X | `critical` | **high** | correctness | S | `core/protocol/wind-protocol/src/schema.rs:269` | ID regex thiếu character-class body: `{1,N}` bind vào ký tự literal cuối prefix, nên mọi ID thật đều FAIL pattern |
| X | `high` | **medium** | test-gap | S | `core/protocol/wind-protocol/tests/schema_drift.rs:96` | Test `id_schema_contains_canonical_prefixes` chỉ assert `starts_with("^ses_")` nên không thể phát hiện pattern sai ở finding trên |
| X | `high` | **high** | correctness | M | `core/protocol/wind-protocol/src/command.rs:160` | `causation_id` là `Option<String>` untyped, bypass hoàn toàn `validate_id` — lỗ hổng validate ngay cạnh các typed ID trong cùng envelope |
| X | `high` | **high** | test-gap | S | `core/protocol/wind-protocol/tests/schema_drift.rs:91` | Quick win #2: siết test drift thành kiểm chứng ngữ nghĩa — nhưng KHÔNG dùng regex crate (chưa có dependency), phải tự assert |


### 6.2 Chưa xử lý (80 mục)

| | Gốc | → Hiệu chỉnh | Category | Effort | Vị trí | Tiêu đề |
|---|---|---|---|---|---|---|
| · | `high` | **high** | correctness | M | `core/protocol/wind-protocol/src/control.rs:223` | deadline_ms / MAX_CONTROL_DEADLINE_MS được validate nhưng không hề được thực thi ở bất kỳ đâu |
| · | `high` | **medium** | safety | S | `core/protocol/wind-protocol/src/control.rs:31` | MAX_CONTROL_MESSAGE_BYTES không bao giờ được áp dụng; đường pipe thật cho phép 4 MiB, gấp 4 lần hạn mức 1 MiB đã tuyên bố |
| · | `high` | **medium** | correctness | S | `core/protocol/wind-protocol/src/schema.rs:337` | JSON Schema lệch với hành vi validate(): protocol_version const=2 trong khi code chấp nhận 1..=2, và deadline_ms thiếu maximum |
| · | `medium` | **medium** | maintainability | M | `core/protocol/wind-protocol/src/control.rs:70` | Thêm ControlMethod variant mới vẫn compile nhưng lệch âm thầm giữa serde, from_str và schema — is_mutating không exhaustive, ALL là mảng cố định 26 |
| · | `medium` | **medium** | correctness | M | `core/protocol/wind-protocol/src/control.rs:198` | retention và max_events không được validate kiểu dữ liệu — giá trị sai lặng lẽ bị thay bằng default thay vì trả lỗi hợp đồng |
| · | `medium` | **medium** | correctness | S | `core/protocol/wind-protocol/src/control.rs:442` | into_result bỏ qua field error khi response mang cả result lẫn error, và thông báo lỗi không nhắc tới error |
| · | `medium` | **medium** | safety | M | `core/protocol/wind-protocol/src/control.rs:484` | EventTail / ControlEvent / SnapshotWatermark không có validate() và không có bound nào cho events.len() |
| · | `low` | **low** | duplication | S | `core/protocol/wind-protocol/src/control.rs:350` | ControlRequest::task_id() là code chết và trùng lặp logic parse của contract::task_id ở crate khác |
| · | `low` | **low** | performance | S | `core/protocol/wind-protocol/src/control.rs:273` | validate() cấp phát một Vec trên mỗi lời gọi và quét O(n·m) cho danh sách payload field |
| · | `nit` | **nit** | maintainability | S | `core/protocol/wind-protocol/src/control.rs:38` | control.rs nên tách khối ControlMethod (177 dòng, 4 bảng tra cứu) thành module riêng |
| · | `high` | **high** | safety | M | `core/kernel/wind-kernel/src/error.rs:413` | message_safe mang đường dẫn tuyệt đối và payload thô: không tồn tại hàm redaction nào trong toàn repo |
| · | `high` | **high** | correctness | M | `core/kernel/wind-kernel/src/error.rs:263` | default_retryable đánh dấu StorageError retryable=true, bao gồm DB corrupt / migration fail / schema quá mới — retry là gây hại |
| · | `medium` | **medium** | correctness | S | `core/kernel/wind-kernel/src/error.rs:264` | ErrorCode::Internal retryable=true không kiểm tra correlation_id, trái với điều kiện ghi trong errors.md §3 |
| · | `medium` | **medium** | safety | S | `core/kernel/wind-kernel/src/error.rs:452` | details_safe không giới hạn kích thước và nhận chuỗi không tin cậy từ provider, đi thẳng ra client |
| · | `medium` | **medium** | test-gap | S | `core/kernel/wind-kernel/src/error.rs:40` | ErrorCategory::ALL thiếu test completeness — thêm category mà quên cập nhật ALL sẽ âm thầm làm schema thiếu giá trị hợp lệ |
| · | `medium` | **medium** | duplication | M | `core/kernel/wind-kernel/src/macros.rs:22` | string_enum! của chính kernel làm đúng việc ErrorCode/ErrorCategory tự viết tay — 60 dòng boilerplate trùng lặp, lệch ở from_str và kiểu ALL |
| · | `medium` | **medium** | correctness | M | `agent/wind-agent/src/verification/runner.rs:192` | correlation_id bị hardcode thành hằng số ở các đường lỗi của agent — mất khả năng truy vết theo request |
| · | `low` | **low** | correctness | S | `core/kernel/wind-kernel/src/error.rs:388` | DomainError::code() gộp Unauthorized/Forbidden thành một code và ép Timeout thành PROVIDER_TIMEOUT |
| · | `low` | **low** | api-design | S | `core/kernel/wind-kernel/src/error.rs:432` | RuntimeError không implement std::error::Error — đây là nguyên nhân gốc khiến call site toàn repo dùng error.to_string() làm message_safe |
| · | `nit` | **nit** | docs | S | `core/kernel/wind-kernel/src/macros.rs:3` | Doc comment của string_enum! liệt kê các business concept, vi phạm ranh giới kiến trúc mà chính crate tuyên bố |
| · | `high` | **high** | correctness | L | `core/protocol/wind-protocol/src/schema.rs:163` | Schema `payload` chỉ ràng `minProperties: 1`, bỏ sót toàn bộ `payload_spec()` per-kind mà Rust `validate()` enforce |
| · | `medium` | **medium** | correctness | S | `core/kernel/wind-kernel/src/error.rs:442` | `maxLength: 512` của `message_safe` chỉ được ép bằng `debug_assert!` — release build phát ra vi phạm schema |
| · | `medium` | **medium** | test-gap | M | `core/protocol/wind-protocol/tests/schema_drift.rs:30` | Test `generation_is_deterministic` về mặt cấu trúc không thể fail — cùng process, cùng BTreeMap, không cover rủi ro thật |
| · | `medium` | **medium** | maintainability | M | `core/protocol/wind-protocol/src/schema.rs:74` | Thứ tự key toàn bộ 6 artifact phụ thuộc feature `serde_json/preserve_order` đang tắt — chưa có gì pin/khoá, bật lên là đổi hết file |
| · | `medium` | **medium** | test-gap | S | `core/protocol/wind-protocol/tests/schema_drift.rs:48` | `ids.schema.json` và `control-envelope.schema.json` không có consumer ngữ nghĩa nào — chỉ được byte-compare, không ai dùng thật |
| · | `low` | **low** | test-gap | S | `core/protocol/wind-protocol/tests/schema_drift.rs:50` | Chế độ `WIND_SCHEMA_WRITE=1` làm test pass vô điều kiện — biến môi trường lọt vào CI là mất hoàn toàn drift check |
| · | `low` | **low** | docs | S | `core/protocol/wind-protocol/src/schema.rs:11` | Doc header của schema.rs liệt kê 5 artifact nhưng `generate_all()` phát 6 — thiếu `control-envelope.schema.json` |
| · | `high` | **high** | api-design | M | `core/protocol/wind-protocol/src/version.rs:71` | `ProtocolVersion` là dead code 42 dòng; version check trên control-plane hot path dùng raw `u32` nên validation `>= 1` của newtype không bao giờ chạy |
| · | `high` | **high** | api-design | L | `core/kernel/wind-kernel/src/identity.rs:262` | `IdSource::next_id` trả về `String` untyped, mất typed-ID guarantee tại port boundary và buộc mọi call-site phải re-validate — 15+ production sites |
| · | `medium` | **medium** | safety | S | `core/protocol/wind-protocol/src/version.rs:148` | `IdempotencyKey::new` chỉ chặn whitespace + `is_control()` (Unicode Cc) nên Cf format-chars như RLO/ZWSP lọt; đồng thời drift với schema thiếu `maxLength` |
| · | `medium` | **medium** | maintainability | M | `core/kernel/wind-kernel/src/identity.rs:220` | `IdKind` chỉ có 15 variant cho 17 ID type — `RepositoryId`/`RequestId` không sinh được qua `IdSource`, và `RequestId` bị sinh kiểu ad-hoc bypass abstraction |
| · | `medium` | **medium** | correctness | M | `runtime/wind-runtime/src/bootstrap/id_source.rs:28` | `Ord` derive trên string + `SystemIdSource` format field biến động rộng ⇒ thứ tự lexicographic không còn khớp thứ tự tạo, phá tính xác định của `BTreeMap<TaskId, _>` |
| · | `medium` | **medium** | safety | S | `runtime/wind-runtime/src/bootstrap/id_source.rs:21` | `SystemIdSource` không dùng CSPRNG — ID hoàn toàn suy đoán được từ clock + PID + counter tuần tự từ 0 |
| · | `critical` | **low** | correctness | S | `core/protocol/wind-protocol/src/command.rs:113` | Optional payload field `control_execution` has no type rule, so a string value silently downgrades a durable coding submission to a plain chat turn |
| · | `high` | **high** | correctness | M | `core/protocol/wind-protocol/src/command.rs:163` | Rust serializes `expected_version: null` and `durability: null`, both of which the committed JSON Schemas reject |
| · | `high` | **medium** | correctness | S | `core/protocol/wind-protocol/src/command.rs:117` | `at_turn_id` is an accepted, allowlisted command field that no code reads — `session.fork` silently ignores the requested fork point |
| · | `high` | **high** | safety | S | `core/protocol/wind-protocol/src/command.rs:138` | `PrincipalKindValue` is decorative: `validate()` never reads `principal.kind`, so a peer-supplied `kind:"system"` envelope parses cleanly |
| · | `medium` | **medium** | correctness | S | `core/protocol/wind-protocol/src/event.rs:88` | Event schema marks `session_id`/`sequence` required, but Rust accepts events carrying neither, so a "per-session monotonic" event can be entirely unscoped |
| · | `medium` | **medium** | correctness | S | `core/protocol/wind-protocol/src/receipt.rs:60` | `CommandReceipt::validate()` checks only one direction of the disposition/result/error matrix; the sibling `ControlResponse` enforces it properly |
| · | `medium` | **medium** | performance | S | `core/protocol/wind-protocol/src/event.rs:15` | `EventKind` validates its grammar but imposes no length bound, unlike every other wire string in the kernel |
| · | `medium` | **medium** | maintainability | S | `core/protocol/wind-protocol/src/command.rs:82` | `CommandKind::is_mutating()` is a `const fn` that ignores its receiver and unconditionally returns `true` |
| · | `medium` | **medium** | correctness | S | `infrastructure/adapters/wind-adapters/src/messaging/command_runtime.rs:231` | `receipt_from_row` silently drops a stored receipt's `result` and `event_cursor` on parse failure and hardcodes the disposition, breaking the module's stated verbatim-replay guarantee |
| · | `low` | **low** | api-design | M | `core/protocol/wind-protocol/src/command.rs:76` | `from_str` is redefined as an inherent O(n) linear scan with `#[allow(clippy::should_implement_trait)]`, shadowing `FromStr` on three public enums |
| · | `high` | **high** | performance | M | `core/kernel/wind-kernel/src/cancellation.rs:70` | Kernel exposes no async-friendly cancellation primitive, forcing a 20 ms busy-poll in the async provider path |
| · | `medium` | **medium** | correctness | S | `core/kernel/wind-kernel/src/cancellation.rs:56` | `CancelToken::check()` emits a `RuntimeError` with an empty `correlation_id`, violating the schema's `minLength: 1` |
| · | `medium` | **medium** | correctness | S | `core/kernel/wind-kernel/src/time.rs:51` | Canonical `to_rfc3339_utc` output is not lexicographically sortable, a trap for the TEXT `occurred_at` column |
| · | `medium` | **medium** | correctness | S | `core/kernel/wind-kernel/src/time.rs:25` | `Timestamp::parse` accepts input that is not RFC3339, including arbitrary separator bytes and lowercase designators |
| · | `low` | **low** | maintainability | S | `core/kernel/wind-kernel/src/event.rs:14` | `EventMetadata` is dead code shadowed field-for-field by `EventEnvelope` |
| · | `low` | **low** | api-design | S | `core/kernel/wind-kernel/src/time.rs:35` | `plus_seconds`/`plus_millis` return `Option`, and the one production caller maps overflow to a semantically wrong error |
| · | `high` | **high** | test-gap | S | `core/kernel/wind-kernel/tests/kernel_purity.rs:152` | Allowlist bypass: `pub use` re-export, `pub static`/`pub fn`/`pub union` hoàn toàn không được quét |
| · | `high` | **high** | correctness | M | `core/kernel/wind-kernel/tests/kernel_purity.rs:124` | Macro depth desync: một dấu `{` trong string literal làm vô hiệu hoá toàn bộ phần scan phía sau |
| · | `high` | **high** | correctness | S | `core/protocol/wind-protocol/src/command.rs:91` | `workspace_id` trong `session.create` chỉ validate NonEmptyString — nhận mọi chuỗi bừa, và test hiện tại không bắt được |
| · | `high` | **high** | test-gap | M | `core/protocol/wind-protocol/tests/contracts.rs:183` | `contract_errors_never_contain_secret_material` chỉ che đúng 1 trong 6 đường — 4 đường thực sự rò secret vào error message |
| · | `medium` | **medium** | test-gap | S | `core/protocol/wind-protocol/tests/dependency_rules.rs:48` | `dependency_rules.rs` bỏ qua `[target.*.dependencies]`, `[build-dependencies]`, `[dev-dependencies]` — đường vòng kinh điển |
| · | `low` | **low** | maintainability | S | `core/protocol/wind-protocol/tests/dependency_rules.rs:10` | `wind-domain` nằm trong ALLOWED_DEPENDENCIES của protocol dù crate đã bị xóa ở P13 |
| · | `medium` | **medium** | test-gap | M | `core/protocol/wind-protocol/tests/dependency_rules.rs:16` | Purity scan bỏ qua `#[cfg(test)]`? Không — nhưng nó quét cả test module trong src, gây nhiễu; vấn đề thật là thiếu `windows-sys`/`clap`/`ureq` ở protocol |
| · | `low` | **low** | duplication | S | `core/kernel/wind-kernel/tests/domain_contract.rs:54` | Test trùng lặp: `every_code_has_known_category` chạy lại đúng thứ unit test trong src đã làm |
| · | `medium` | **medium** | test-gap | M | `core/protocol/wind-protocol/tests/contracts.rs:168` | Thiếu test biên cho `MAX_IDEMPOTENCY_KEY_LEN`, `EventKind` segment count, và `sequence` upper bound |
| · | `low` | **low** | maintainability | S | `tests/architecture/file_size.rs:62` | `file_size.rs` không có khả năng fail-vacuous, nhưng ngưỡng 1000 LOC biến kernel lớn dần thành debt thay vì cảnh báo |
| · | `low` | **low** | correctness | S | `core/kernel/wind-kernel/src/time.rs:57` | Timestamp::to_rfc3339_utc format sai cho năm âm — output '-001-01-01T00:00:00Z' không parse lại được |
| · | `medium` | **medium** | maintainability | S | `core/kernel/wind-kernel/Cargo.toml:1` | Không có [workspace.lints] và không có [lints] ở hai crate core — deny warnings phải truyền tay, không tự động áp cho crate mới |
| · | `nit` | **nit** | duplication | S | `core/protocol/wind-protocol/src/command.rs:93` | payload_spec có arm trùng lặp — SessionResume/SessionFork tách khỏi arm chứa 5 kind cùng trả về |
| · | `nit` | **nit** | docs | S | `schemas/README.md:17` | schemas/README.md trỏ tới `wind_runtime::diagnostics::schema::generate_all()` — sai crate, và mô tả 16 ID ở bản cũ |
| · | `high` | **high** | duplication | M | `core/kernel/wind-kernel/src/error.rs:127` | ErrorCode/ErrorCategory/CommandKind/ControlMethod tự chép lại đúng thứ `string_enum!` của chính kernel đã làm — 187 LOC boilerplate + 3 vòng quét tuyến tính |
| · | `high` | **high** | correctness | S | `core/protocol/wind-protocol/src/error.rs:7` | `ContractError` và `RuntimeError` là hai taxonomy cạnh tranh với 0 impl `From` ở cả hai chiều — 3 crate tự chế mapping, một crate gộp nhầm version error thành InvalidCommand |
| · | `high` | **high** | duplication | M | `core/protocol/wind-protocol/src/version.rs:143` | Vỏ newtype-String (new/as_str/Display/Serialize/Deserialize) viết tay lần thứ 2 và lần thứ 3 cho IdempotencyKey và EventKind, dù `define_id!` đã sinh sẵn |
| · | `medium` | **medium** | duplication | M | `core/protocol/wind-protocol/src/control.rs:288` | `PayloadRule` (bảng rule theo loại command) tồn tại ngay trong crate nhưng `ControlRequest` không dùng — 66 dòng check thủ công, 16 field allowlist không có rule nào |
| · | `low` | **low** | api-design | S | `core/kernel/wind-kernel/src\cancellation.rs:37` | `CancelToken` và `CancellationToken` là hai tên cho một type, cộng thêm type thứ ba cùng tên ở `wind-model` — alias còn được purity-test "thông cố" |
| · | `low` | **low** | duplication | S | `core/protocol/wind-protocol/src/receipt.rs:27` | Bốn chỗ kiểm tra "sequence >= 1" với hai thông điệp khác nhau, và hai struct sequence không có check nào |
| · | `medium` | **medium** | performance | M | `core/kernel/wind-kernel/src/time.rs:52` | Timestamp::to_rfc3339_utc dùng format! với 7 tham số — chậm hơn 3.9–5.2× so với bản ghi vào buffer stack, output byte-identical |
| · | `medium` | **medium** | performance | M | `core/protocol/wind-protocol/src/control.rs:384` | Control path serialize 2 lần: to_value() dựng cây Value trung gian rồi to_string() lại đi lần nữa — 2.9× chậm hơn serialize thẳng |
| · | `low` | **low** | performance | S | `core/protocol/wind-protocol/src/command.rs:237` | validate_rule và validate_session_id cấp phát một String rồi drop ngay chỉ để kiểm tra — 33.8 ns thay vì 6.0 ns, chiếm 28% ControlRequest::validate |
| · | `low` | **low** | performance | S | `core/kernel/wind-kernel/src/error.rs:205` | ErrorCode::from_str quét tuyến tính 33 phần tử thay vì match — 13.7 ns cho code ở index 31, trong khi string_enum! cùng crate đã làm đúng |
| · | `critical` | **low** | test-gap | M | `core/kernel/wind-kernel/src/identity.rs:130` | `define_id!` là đường vòng hoàn toàn cho allowlist — ModelId, ApprovalId, ProviderId lọt vào kernel mà purity suite không phát hiện |
| · | `medium` | **medium** | test-gap | S | `schemas/tests/conftest.py:11` | `ids.schema.json` và `control-envelope.schema.json` không có consumer ngữ nghĩa nào — chỉ byte-compare, không validate ID thật |
| · | `low` | **low** | test-gap | S | `tests/architecture/file_size.rs:26` | `file_size.rs` không tạo bất kỳ tín hiệu nào cho `core/` — 651 LOC nằm dưới ngưỡng, gate im lặng trên crate blast radius rộng nhất |
| · | `medium` | **medium** | maintainability | S | `core/kernel/wind-kernel/src/cancellation.rs:37` | Quick win #4: bỏ alias CancellationToken — blast radius đo được là 10 file, KHÔNG phải 30 (30 là count thô có target/) |
| · | `high` | **high** | api-design | M | `core/kernel/wind-kernel/src/error.rs:122` | CORRECTION quan trọng cho kế hoạch: đừng "gộp error taxonomy" — grep StorageError=664 là ĐẾM SAI, đó là type KHÁC |
| · | `low` | **low** | api-design | S | `core/kernel/wind-kernel/src/time.rs:101` | KHÔNG NÊN LÀM: thêm bound Send+Sync cho Clock — đã có sẵn, tốn 57 call site vô ích |
| · | `medium` | **medium** | maintainability | S | `core/kernel/wind-kernel/src/lib.rs:28` | Bảng xếp hạng effort/rủi ro: thứ tự nên làm cho core/ — 4 quick win S trước, rồi mới tới việc M |


---

## 7. Ghi chú về phương pháp

- **Sub-agent sửa file không được phép.** Một agent đã thêm 3 typed ID vào
  `identity.rs` để chứng minh claim về allowlist bypass, và tạo scratch test file.
  Cả hai đã ghi nhận ở §2. Khi chạy agent có quyền ghi, cần khoá lại
  (`subagent_type` read-only) hoặc chạy trong worktree riêng.
- **Một agent bị classifier chặn khi đề xuất xoá 6 file** — đây là hành vi đúng,
  không phải sự cố. Không có file nào bị xoá.
- **Bạn sửa `core/` song song trong lúc audit chạy.** `time.rs` đổi lúc 15:56,
  sau khi workflow kết thúc 15:31. 3 test đỏ hiện tại thuộc thay đổi đó, không
  phải của tôi:

  | Test | Vị trí | Cần sửa |
  |---|---|---|
  | `time::tests::timestamp_roundtrip_and_canonical_z` | `time.rs:117` | `2026-09-11T10:00:00Z` → `.000000000Z` |
  | `contract_002_event_semantic_roundtrip` | `schemas/examples/event-envelope.valid.json:7` | `occurred_at` thêm phần thập phân |
  | `contract_002_receipt_golden_fixture` | `schemas/examples/command-receipt.valid.json:8` | `received_at` thêm phần thập phân |

  Tôi không tự sửa 3 chỗ này để không đụng vào thay đổi đang dở của bạn.
