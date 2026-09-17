# WA00 — Xác minh hiện trạng và khóa baseline

Trạng thái: **PLANNED**. Nguồn: kiến trúc đích §2, §5, §14, §18, §21–24.
Đọc trước: [quy ước chung](README.md). Tiếp theo: [WA01](WA01-correctness-recovery.md).

## Mục tiêu và phạm vi

Tạo baseline chạy lại được và bản đồ claim → code → test → evidence. Xác minh các rủi ro trước khi sửa runtime hoặc chuyển cây thư mục. Không coi README, tên test hay báo cáo cũ là bằng chứng test pass. Không triển khai desktop, delegation hay migration ownership trong WA00.

Đầu vào: repository hiện tại, Cargo.lock, toolchain, migrations, scripts, ADR-001..017 và kiến trúc đích. Gate đầu vào: ghi được revision/dirty state; có khu vực fixture tách khỏi dữ liệu người dùng. Thiếu môi trường được ghi blocked theo suite.

## Bản đồ đọc và file dự kiến

Hiện có: `Cargo.toml`, `rust-toolchain.toml`, `scripts/check.ps1`, `scripts/test.ps1`, `docs/adr/`, `docs/refactor/migration-ledger.md`, `migrations/sqlite/`, `crates/wind-router/README.md`.

```text
docs/architecture/target-v1/
  baseline.md              môi trường, revision, lệnh tái lập
  inventory.md             package/process/store/test owners
  claim-evidence.md        claim, nguồn, trạng thái, evidence
  contract-map.md          API, caller/callee, compatibility
  migration-map.md         old path -> owner đích, shim, rủi ro
  acceptance-matrix.md     S01-S16 -> runner -> evidence
docs/adr/<next>-target-v1-baseline.md
artifacts/evidence/target-v1/WA00/<run-id>/
```

Đây là đầu ra **của triển khai WA00**, không tạo báo cáo baseline giả trong bước soạn kế hoạch. Dùng ADR hiện tại trước; WA02 quyết định chuyển nguyên bộ sang `docs/decisions/` nếu cần.

## WA00.P1 — Khảo sát repository và ownership

**Đầu vào:** revision đã ghi nhận, workspace metadata.

1. `WA00.P1.T1`: lập danh sách Cargo packages/targets/features, binary entrypoints và dependency edges; đối chiếu file thật với README. Dùng code graph nếu có, nếu thiếu dùng metadata và tìm kiếm file.
2. `WA00.P1.T2`: trace một coding task từ CLI → runtime → agent → model/router → tool → receipt → verification → terminal; ghi file/symbol của từng quyết định.
3. `WA00.P1.T3`: inventory SQLite migrations/tables/writers, event sources, artifact store, config và secret references. Đếm bảng từ schema thực tế thay vì mặc định con số 26.
4. `WA00.P1.T4`: ghi các implementation cạnh tranh: gateway/router retry, provider health, verdict, recovery, path authority; phân loại đang gọi/legacy/chưa xác minh.

**Đầu ra:** inventory, contract-map, danh sách tài liệu stale và migration-map bản đầu.
**Gate:** mỗi state machine/table group có owner hiện tại hoặc unknown chỉ rõ cách tìm; mỗi binary có startup/shutdown path. Không có kết luận “không dùng” chỉ vì không thấy import trực tiếp.

## WA00.P2 — Baseline build/test và môi trường

**Đầu vào:** inventory runners và preconditions.

1. `WA00.P2.T1`: lưu OS, CPU/GPU/RAM/disk, Rust/Python/tool versions và config hash đã redact. Tách offline, Windows-native, live-provider, engine/hardware suites.
2. `WA00.P2.T2`: chạy `scripts/check.ps1` bằng lệnh ở README; nếu lỗi, lưu lỗi và chạy suite độc lập còn lại. Không sửa lỗi behavior lớn trong PR baseline.
3. `WA00.P2.T3`: tái lập một task scripted thành công và một task thất bại có kiểm soát; lưu DB snapshot fixture, event/receipt/verdict và output artifact.
4. `WA00.P2.T4`: đo cold start, task completion, memory/queue, cancellation và recovery nếu có harness. Ghi phương pháp, số lần chạy và variation; chưa đặt SLO tùy tiện.

**Đầu ra:** baseline manifest, suite status, fixture tái lập, danh sách lỗi cản trở.
**Gate:** baseline coding chạy được; suite quan trọng có kết quả thật. Nếu không chạy được, ghi BLOCKED và lập fix prerequisite có phạm vi trước WA01; không đánh dấu WA00 pass.

## WA00.P3 — Kiểm chứng claim và dựng fault harness

**Đầu vào:** trace, fixture và baseline logs.

1. `WA00.P3.T1`: gắn S01–S16 với test đã có, test cần thêm và owner. “Có test” chỉ là coverage candidate cho đến khi kiểm tra assertions và chạy.
2. `WA00.P3.T2`: thử lost-submit, restart host/router, replay stream và stale file bằng scripted provider. Dùng barrier tại durable boundary, không chỉ sleep ngẫu nhiên.
3. `WA00.P3.T3`: phân loại claim CONFIRMED/REFUTED/UNKNOWN kèm commit, command và artifact. Đánh dấu lỗ hổng test nếu fixture che khuất crash window.
4. `WA00.P3.T4`: xác minh test nằm trong runner thực; giữ harness có thể tái dùng ở WA01 và các phase sau.

**Đầu ra:** claim-evidence, acceptance-matrix và fault harness tối thiểu.
**Gate:** mọi claim correctness trọng yếu có evidence hoặc unknown cụ thể; unknown không bị diễn giải thành “đã an toàn”. S12/S13 chưa có subsystem được ghi NOT_RUN, không ép triển khai beta ở đây.

## WA00.P4 — Chốt ADR và backlog thực thi

**Đầu vào:** kết quả P1–P3.

1. `WA00.P4.T1`: ghi ADR về owner runtime/router, source-of-truth stores, channel boundaries, compatibility và quá trình strangler migration; liên kết ADR-017 thay vì tạo retry policy thứ hai.
2. `WA00.P4.T2`: xếp lỗi WA01 theo severity; mỗi lỗi có reproduction, expected behavior, owner và test cần đạt.
3. `WA00.P4.T3`: chốt migration batches WA02 và danh sách spike: IPC/Tauri, GUI/GPU isolation, engines, encoder, signing/schema rollback.
4. `WA00.P4.T4`: bàn giao read-set, baseline hashes, commands và open questions. Cập nhật kế hoạch sau bằng phát hiện thực tế, không viết lại lịch sử evidence.

**Đầu ra:** ADR, backlog WA01/WA02, baseline được khóa.
**Gate:** có đường đi từ mỗi rủi ro tới đầu việc và tiêu chí nghiệm thu; không còn ambiguity về owner cần sửa đầu tiên.

## Kiểm thử và gate WA00

| ID | Kiểm chứng | Đạt khi |
|---|---|---|
| WA00-T01 | Tái lập baseline từ revision/config ghi nhận | Build + scripted task có artifact/verdict tương ứng |
| WA00-T02 | Inventory so Cargo metadata/schema | Không bỏ package/table đang hoạt động; owner không rõ được ghi unknown |
| WA00-T03 | Evidence review | Mỗi claim trọng yếu có nguồn, trạng thái và lệnh xác minh |
| WA00-T04 | Runner discovery | Test được đăng ký; skipped/not-run không tính pass |

Gate cuối: baseline runnable; inventory/ADR/backlog có thể giao cho một AI khác mà không cần suy đoán hiện trạng. Chưa có yêu cầu mọi target feature phải tồn tại.

## Rollback và bàn giao

WA00 chủ yếu thêm tài liệu/fixture/harness. Nếu harness gây thay đổi runtime, tách instrumentation và tắt mặc định; không sửa dữ liệu thật. Bàn giao WA01 bản sao DB fixture và hash evidence, không secrets. Chia PR: inventory → baseline/harness → ADR/backlog; mỗi PR tự review được.
