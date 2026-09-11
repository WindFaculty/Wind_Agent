# G01 — Nền tảng repository, cấu hình, build và CI

Thuộc giai đoạn 1: G00–G04. Trạng thái: **đã triển khai và nghiệm thu** (2026-09-11) — báo cáo tại [g01/g01-test-report.md](g01/g01-test-report.md) và [g01/g01-final-verdict.md](g01/g01-final-verdict.md). Tài liệu này giữ nguyên như kế hoạch gốc; mọi path implementation thực tế nằm trong các deliverable G01.

Phụ thuộc: cổng [G00](g00-architecture-and-contracts.md). Tiếp theo: [G02](g02-durable-runtime.md). Công sức tham chiếu: 1–2 người-tuần trước dự phòng; ước lượng lại nếu toolchain hoặc schema generator cần nghiên cứu thêm. Owner: Rust/tooling, phối hợp người phụ trách kiểm thử.

Nguồn: [kế hoạch tổng](../../../windagent_development_plan.md), [kiến trúc đích](../../../windagent_target_architecture.md), [dependency model](../../13-dependency-model.md). Mọi path implementation dưới đây là đầu ra dự kiến. Không có lệnh nào trong tài liệu này được coi là đã chạy.

## 1. Mục tiêu và kết quả quan sát được

Một môi trường Windows sạch có thể bootstrap, build CLI, kiểm tra cấu hình, sinh schema và chạy các test nền tảng bằng hướng dẫn thống nhất. Các giai đoạn sau có chỗ đặt code và CI kiểm tra dependency, contract và dữ liệu nhạy cảm ngay khi thêm tính năng.

Demo cuối giai đoạn: checkout → bootstrap → build → `wind-agent doctor` → kiểm tra config đúng/sai → chạy test fixtures → sinh lại schema không tạo diff.

Điều kiện đầu vào:

- ADR-001/009/011/012/014 đã có kết luận dùng được; names và versions của contracts được xác định.
- Có định dạng ID/envelope/error và bộ mẫu valid/invalid từ G00.
- Có công cụ build, native prerequisites và chính sách dependency phù hợp máy Windows chuẩn.
- Vùng mã nguồn cũ đang bị xóa không được khôi phục hàng loạt để lấp workspace mới; phần tái sử dụng cần đánh giá riêng.

## 2. Phạm vi module và artifact

| Vị trí dự kiến | Nội dung phải có ở G01 |
|---|---|
| `Cargo.toml`, `Cargo.lock` | Workspace và dependencies đã khóa; chỉ members có implementation/target thực |
| `rust-toolchain.toml` | Toolchain theo ADR-014; cách nâng cấp có kiểm chứng |
| `pyproject.toml`, `uv.lock` | Tooling/virtual workspace cho protocol fixtures; chưa có intelligence production |
| `crates/wind-domain/` | IDs, domain errors và state types tối thiểu |
| `crates/wind-contracts/` | Command/event/DTO/protocol/ports nền tảng; schema generation interface |
| `crates/wind-config/` | Load, validate, environment/profile và effective config |
| `crates/wind-observability/` | Logging/tracing setup, redaction, correlation |
| `crates/wind-app/` | Bootstrap composition, dependency wiring và shutdown nền tảng |
| `apps/cli/` | Version, doctor, config commands và exit conventions |
| `config/wind.toml`, `config/logging.toml` | Cấu hình mẫu không secret, versioned |
| `schemas/commands`, `events`, `ipc`, `config` | Schema do generator sinh, kèm fixtures |
| `scripts/bootstrap`, `build`, `test`, `lint`, `dev` | Entrypoint tác vụ có exit code và hướng dẫn |
| `.github/workflows/`, `tests/`, `docs/` | CI đúng test target, fixtures, README và quy trình phát triển |

Các nhóm schema/tool/model/provider khác được thêm khi G03/G04 dùng tới. Không tạo 35 crate rỗng hoặc bỏ qua checks chỉ để workspace trông đầy đủ.

## 3. Thiết kế workspace và dependency

### 3.1. Dependency rules

| Package | Được phụ thuộc | Bị cấm ở runtime dependency |
|---|---|---|
| `wind-domain` | Thư viện value types/serialization theo ADR, không có I/O | SQLite, HTTP, filesystem adapter, provider SDK, Python/UI |
| `wind-contracts` | Domain và công cụ mô tả protocol/schema | Storage/executor/provider implementation |
| `wind-config` | Domain/contracts khi cần | Agent strategy, provider SDK |
| `wind-observability` | Logging/tracing primitives và safe metadata | Business workflow hoặc authority writer riêng |
| `wind-app` | Các runtime/adapter được ghép nối theo phase | Không chuyển business decision vào CLI/UI |
| `apps/cli` | Application facade, contracts và presentation utilities | Gọi thẳng storage/provider/executor để bỏ qua application facade |

Kiểm tra cả dependencies trực tiếp và feature kéo theo dependencies. Dev-dependency phục vụ fixture không được trở thành đường đưa capability I/O vào public domain API. Các feature không hỗ trợ phải báo rõ thay vì bật implementation khác có quyền rộng hơn.

### 3.2. Python ở giai đoạn nền tảng

Root Python configuration phục vụ tooling hoặc protocol fixture tối thiểu, không yêu cầu khởi tạo intelligence worker production. Nếu dùng test Python cho JSON schema, test chỉ kiểm tra payload hợp đồng. Chỉ thêm `python/wind_intelligence` làm workspace member khi có package hợp lệ; không để CI báo pass do không phát hiện test nào.

Nếu chưa có Python tests ở G01, CI phải ghi rõ job chưa áp dụng và bàn giao điều kiện kích hoạt ở G05. Cross-language schema fixture có thể được chạy sớm nếu đã có generator/validator phù hợp.

## 4. Domain, contracts và schema generation

1. Tạo newtype ID riêng cho từng entity; parse/serialize round-trip và báo lỗi có kiểu. Không coi `session_id` hợp lệ là đã được truy cập session.
2. Định nghĩa states và envelope theo ADR G00; chưa cần implement transition business handlers ở G01.
3. Wire DTO tách khỏi runtime object: không serialize DB connection, process handle, credential hoặc execution ticket nội bộ.
4. Schema có version và canonical generation order. Generator đọc definitions nguồn, không duy trì một bộ DTO Python viết tay song song.
5. Positive/negative fixture cho missing field, unknown kind/version, malformed ID, overflow và payload quá lớn theo giới hạn contract.
6. Thêm kiểm tra schema drift trong CI: sinh lại rồi so với artifact được version control; mọi thay đổi contract đi kèm fixture và ghi chú compatibility.
7. Khóa quy tắc unknown fields: mặc định từ chối field nhạy cảm/không có trong request schema; cách forward compatibility cho event phải được ADR xác định rõ.
8. Ports nền tảng chỉ là interface có use case cụ thể. `DurableCommit`/unit-of-work cho G02 phải cho phép commit nhiều mutation cùng event/receipt, không lộ transaction handle SQLite cho domain/runtime.

Hợp đồng lỗi đề xuất: `kind`, `message`, `retryable`, `correlation_id`, `details` đã lọc. `retryable` chỉ mô tả khả năng kỹ thuật; G04 vẫn kiểm tra side-effect safety trước khi thực sự retry.

## 5. Cấu hình và môi trường

### 5.1. Quy trình load

Xác định config root → đọc defaults/version → đọc global config → chọn profile hợp lệ → đọc workspace config đã giới hạn → nhận CLI/environment override được cho phép → validate schema và semantics → tạo immutable effective config.

Quy tắc ưu tiên trên áp dụng các lựa chọn vận hành, không cho workspace config ghi đè hard policy. Mọi lựa chọn mở rộng quyền thực thi phải có đường cấu hình được tin cậy và sẽ được policy ở G04 kiểm tra. Biến môi trường được nạp qua danh sách có tên rõ ràng, không trộn tùy ý toàn bộ environment vào config/context.

### 5.2. Các trường nền tảng

| Nhóm | Trường đề xuất | Validation |
|---|---|---|
| Schema | `config_version` | Version hỗ trợ, không đọc ngầm format mới |
| Runtime | `runtime_root`, `profile`, shutdown deadline | Path absolute sau resolve; deadline hữu hạn |
| Logging | level, format, destination, rotation/size | Giá trị hợp lệ, không ghi secret vào log path hoặc payload |
| Queue defaults | capacity, enqueue timeout | Số dương hữu hạn; giá trị giới hạn từ G00 |
| Diagnostics | telemetry/export behavior | Local diagnostics mặc định; chỉ xuất trường đã lọc |
| Feature flags | Danh sách tên feature được biết | Flag không tồn tại phải báo lỗi |

`runtime_root` chứa `.wind` data layout và được resolve độc lập với cwd. Nếu nằm trong workspace thì trở thành vùng được bảo vệ khỏi agent tools ở G04. `doctor` đọc config và kiểm tra điều kiện; việc tạo/migrate storage được thực hiện bởi bootstrap G02, không âm thầm trong một lệnh chẩn đoán chỉ đọc.

Các file `models.toml`, `providers.toml`, `tools.toml`, `policy.toml`, `sandbox.toml`, `agents.toml` được thêm với feature tương ứng. Mẫu config không có API key thật, access token hoặc đường dẫn riêng của máy người viết.

## 6. Logging, redaction và CLI contract

Log event gồm timestamp, level, component, correlation ID và entity IDs khi có. Chỉ serializable safe metadata được truyền vào logger. Tạo redaction ở đầu vào logging và ở diagnostics export; không chỉ dựa vào UI che chuỗi.

Test với credential giả được đặt trong authorization header, nested error, query value, config và provider response fixture. Stack trace/debug metadata không được tự động dump toàn bộ object chứa secret. G03 tiếp tục kiểm chứng boundary với provider thật.

CLI đề xuất:

| Command | Hành vi |
|---|---|
| `wind-agent --version` | Version/build metadata và protocol version có sẵn |
| `wind-agent doctor` | Kiểm tra công cụ/config/điều kiện hỗ trợ; chỉ đọc |
| `wind-agent config validate --file <path>` | Schema + semantic validation, báo vị trí lỗi |
| `wind-agent config show --effective` | Hiển thị cấu hình đã resolve và che dữ liệu nhạy cảm |
| `--json` trên command được hỗ trợ | stdout là output máy đọc; diagnostics sang stderr |

Exit convention chung đề xuất để G02–G04 dùng: `0` thành công; `2` input/config không hợp lệ; `10` bị policy từ chối; `11` cần quyết định/đang chờ nên chưa hoàn tất; `12` bị hủy; `13` thực thi/verification thất bại; `14` conflict; `70` lỗi nội bộ. G01 chỉ dùng các mã áp dụng ở giai đoạn này. Error kind trong JSON phân biệt timeout, provider error và lỗi kiểm chứng chi tiết hơn exit code.

## 7. Test harness và CI phải vận hành thật

| Lớp | Cách tổ chức đề xuất | Yêu cầu |
|---|---|---|
| Rust unit | Test module bên crate sở hữu code | IDs, config, safe error/redaction |
| Rust contract | Test targets khai báo rõ trong manifest của package thích hợp | Đọc schema fixtures tại `tests/rust/contracts/` |
| Component/E2E sau này | Entry targets đăng ký từ app/test harness đang có | Không chỉ đặt file dưới root `tests/` mà không đăng ký runner |
| Python protocol | Theo test discovery config, nếu đã có fixture chạy | Job report số case; không coi suite rỗng là đạt |
| Dependency/schema checks | Script versioned gọi từ CI | Vi phạm chủ động được fixture chứng minh là làm check fail |

Fixture tối thiểu: fake clock có thể advance; deterministic ID source cho test; scripted model steps; fake tool recording invocation; worker stdout/exit fixture. Chỉ cài interface cần cho giai đoạn; mở rộng fixture khi G02–G04 thêm hành vi. Không viết test chỉ kiểm tra rằng class hoặc thư mục tồn tại.

CI mỗi PR: format → lint → build/check → unit/contract → schema drift → dependency rules. Windows là required job; các check nền tảng đa OS thêm theo khả năng nhưng không tuyên bố sandbox đa OS đã được hỗ trợ.

Lệnh tham chiếu dự kiến sau khi scripts/manifests được triển khai:

```powershell
rtk proxy cargo fmt --all -- --check
rtk proxy cargo clippy --workspace --all-targets -- -D warnings
rtk proxy cargo test --workspace --locked
rtk proxy powershell -NoProfile -File scripts/test/run.ps1
```

Script tổng phải ghi rõ suites đã chạy, suites chưa áp dụng và exit code của lỗi đầu tiên. Không tải dependencies mạng trong mỗi test case; bootstrap và dependency restore là bước riêng.

## 8. Backlog triển khai

| ID | Phụ thuộc | Implementation/đầu ra | Cách nghiệm thu |
|---|---|---|---|
| G01-01 | G00 gate | Cargo/uv/toolchain baseline và bootstrap scripts | Clean machine build đúng version, lockfile không đổi |
| G01-02 | 01 | Domain IDs, envelopes, config/redaction foundations | Round-trip và negative fixtures; không I/O dependency trong domain |
| G01-03 | 02 | Test targets, scripted fixtures, CI ban đầu | Runner phát hiện case; test lỗi chủ động làm CI fail |
| G01-04 | 02 | Schema generation và compatibility fixtures | Sinh hai lần cùng kết quả; schema drift bị CI chặn |
| G01-05 | 02 | Config layering, validation và effective view | Unknown field/profile, invalid path/deadline bị phát hiện |
| G01-06 | 05 | CLI doctor/config/version qua `wind-app` | Exit/stdout/stderr đúng contract; doctor không mutate storage |
| G01-07 | 03,04 | Dependency checks và redaction diagnostics tests | Dependency cấm và secret fixture bị phát hiện |
| G01-08 | 03–07 | README, scripts, walkthrough và bàn giao G02 | Một người khác làm theo README trên môi trường sạch |

Chia PR theo bốn lát triển khai: workspace/toolchain; domain/contracts/schema; config/observability/CLI; CI/harness/docs. Mỗi PR build được và không chứa code production placeholder trả success để vượt test.

## 9. Ma trận kiểm thử nghiệm thu

| Case | Tình huống | Kết quả mong muốn |
|---|---|---|
| G01-T01 | Clone sạch và bootstrap theo README | Build/test hoàn tất với version đã khóa |
| G01-T02 | Parse ID hợp lệ và ID loại khác | Round-trip đúng; không lẫn ID bằng cast ngầm ở public API |
| G01-T03 | Request sai version/kind/required field | Lỗi có kiểu, không crash hoặc chấp nhận mặc định |
| G01-T04 | Schema generation lặp lại | Artifact giống nhau, working tree không có drift |
| G01-T05 | Thêm dependency cấm vào fixture | Architecture check fail có đường phụ thuộc |
| G01-T06 | Config layer/profile/CLI override xung đột | Kết quả theo precedence; không mở rộng hard policy |
| G01-T07 | Credential giả trong nested error/config | Log và diagnostics không chứa giá trị giả gốc |
| G01-T08 | CLI `--json`, config lỗi, doctor | stdout parse được; stderr và exit code đúng |
| G01-T09 | Một test cố tình fail trong harness fixture | Script và CI thất bại; không che failure bằng bước sau |
| G01-T10 | Không cài Python intelligence | CLI foundation và Rust tests vẫn chạy; job Python thể hiện đúng applicability |

Evidence: log bootstrap đã lọc, CI run, test report, schema diff report và dependency report. Lưu hướng dẫn/tóm tắt trong `docs/operations/development-setup.md`; artifact log có thể ở hệ thống CI hoặc vùng runtime thử, không commit credential/binary lớn.

## 10. Cổng nghiệm thu và bàn giao G02

- [ ] Các package thuộc G01 có implementation và build target hợp lệ.
- [ ] Test runner thực sự chạy các case liên quan; required jobs pass trên Windows chuẩn.
- [ ] IDs/contracts/schemas có nguồn sở hữu và quy trình cập nhật thống nhất.
- [ ] Config sai bị chặn trước bootstrap; hard policy không bị workspace override.
- [ ] CLI doctor/config dùng application facade, output đúng contract.
- [ ] Logging/export che secret fixture; không có credential trong repository.
- [ ] Dependency forbidden checks và schema drift check hoạt động.
- [ ] README có thể làm theo từ môi trường sạch; G02 nhận writer/commit port và fixtures cần thiết.

G01 chưa nghiệm thu model thật, SQLite lifecycle, tool execution hoặc sandbox. Những capability đó phải giữ trạng thái chưa triển khai thay vì xuất hiện như tính năng thành công trong CLI.
