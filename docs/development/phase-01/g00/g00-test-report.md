# G00 Test Report

Ngày chạy: 2026-09-11. Máy: ASUS ROG Strix G16 (Windows 11 25H2 build 10.0.26200.9445, non-admin). Toolchain: Rust 1.97.1 MSVC, Python 3.11.15 + jsonschema 4.26.0, SQLite 3.45.0 bundled, git 2.55.0.

## 1. Tổng hợp

| Nhóm | Tests | PASS | FAIL | BLOCKED | Kết luận |
|---|---:|---:|---:|---:|---|
| M1 Scope | 3 | 3 | 0 | 0 | PASS |
| Authority/ADR | 4 | 4 | 0 | 0 | PASS |
| Contract | 6 | 6 | 0 | 0 | PASS |
| Windows Sandbox | 6 | 6 | 0 | 0 | PASS |
| Process Control | 5 | 5 | 0 | 0 | PASS |
| SQLite | 7 | 7 | 0 | 0 | PASS |
| Artifact | 7 | 7 | 0 | 0 | PASS |
| IPC Worker | 9 | 9 | 0 | 0 | PASS |
| Security Boundary | 4 | 4 | 0 | 0 | PASS |
| Recording Feasibility | 7 | 2 | 0 | 5 | LIMITED (capture deferred) |
| Invariant Mapping | 5 | 5 | 0 | 0 | PASS |
| **Tổng** | **63** | **58** | **0** | **5** | Không FAIL; 5 BLOCKED thuộc recording capture |

## 2. Lệnh chạy

```powershell
python -m pytest schemas/tests -q
cd spikes
cargo run --offline -p sp01-sandbox --bin sp01-sandbox
cargo run --offline -p sp02-process-tree --bin sp02-process-tree
cargo run --offline -p sp03-sqlite --bin sp03-sqlite
cargo run --offline -p sp04-artifact --bin sp04-artifact
cargo run --offline -p sp05-ipc --bin sp05-ipc
cargo run -p sp06-provider --bin sp06-provider   # OPENROUTER_API_KEY
```

## 3. Test case records

### M1 Scope

```text
Test ID:      G00-01-T01..T03
Requirement:  12 scenario M1-A01..A12 có happy/failure/cancel-recovery; traceability về G01–G04; không phụ thuộc out-of-scope
Environment:  review tài liệu (không cần runtime)
Input:        m1-acceptance-scenarios.md, m1-scope.md, m1-use-cases.md, mvp-acceptance.md
Procedure:    đối chiếu từng UC/scenario; kiểm tra deferred list
Expected:     mỗi capability ≥1 happy + failure/cancel/recovery; 0 capability không owner; 0 dependency ngoài scope
Actual:       12/12 scenario đủ field; mapping đủ; deferred list khóa
Status:       PASS
Evidence:     docs/development/phase-01/g00/m1-*.md, docs/operations/mvp-acceptance.md
Issue:        —
Retest:       khi thay đổi scope
```

### Authority/ADR

```text
Test ID:      G00-02-T01..T04
Requirement:  100% mutation có đúng một authority owner; dependency direction; Python advisory; client input-only
Environment:  review + ADR + SP-01/02/05 evidence
Procedure:    single-authority walk-through 6 mutation; dependency review; Python privilege review; client review
Expected:     không hai owner; không circular; Python không key/DB/tool; client không ghi state
Actual:       6/6 mutation một owner; 0 circular; worker env không key (SP-05 IPC-08); client chỉ command
Status:       PASS
Evidence:     docs/development/phase-01/g00/authority-matrix.md, docs/architecture/authority-boundaries.md, docs/adr/**
Issue:        —
Retest:       G01 dependency check CI
```

### Contract (G00-03 T01–T06)

```text
Test ID:      G00-03-T01..T06
Requirement:  transition contract; idempotency; schema round-trip; version rejection; error mapping; IPC malformed input
Environment:  Python 3.11.15 + jsonschema 4.26.0; schemas/
Input:        schemas/examples/** (valid + invalid)
Procedure:    python -m pytest schemas/tests -q
Expected:     T01 valid allowed/invalid rejected/terminal immutable; T02 duplicate/conflict; T03 round-trip giữ semantics;
              T04 version 2 rejected; T05 mọi code có category, unknown → INTERNAL; T06 host không crash
Actual:       6/6 PASS trong 0.02s; 27 error codes/12 categories; IPC 5/5 subcase
Status:       PASS (schema-level; serde round-trip Rust thuộc G01-P2)
Evidence:     evidence/g00/contracts/run.json
Issue:        Rust serde round-trip chưa có vì domain types thuộc G01
Retest:       G01-P2
```

### Windows Sandbox (SP-01)

```text
Test ID:      G00-04-FS-01..04, NET-01 (deny)
Requirement:  workspace write ALLOW; traversal/absolute/junction DENY; network denied profile
Environment:  Windows 11 26200 non-admin
Procedure:    cargo run --offline -p sp01-sandbox
Expected:     4 deny không chạm ngoài; write trong allowed OK; outbound denied
Actual:       6/6 PASS (canonical/junction, ACL deny, AppContainer launch, lowbox fs, lowbox network, baseline)
Status:       PASS (network allow profile CHƯA test)
Evidence:     spikes/SP-01-sandbox/evidence/run.json
Issue:        internetClient allow chưa kiểm chứng — G04 phải test trước khi bật
Retest:       G04-P3
```

### Process Control (SP-02)

```text
Test ID:      G00-04-PROC-01..04
Requirement:  spawn tracked; kill tree; timeout terminal; cancellation cleanup
Environment:  Windows job object
Procedure:    cargo run --offline -p sp02-process-tree
Expected:     tree chết toàn bộ, không survivor, cleanup ≤ grace
Actual:       5/5 PASS; cleanup_ms=0; survivors=[]
Status:       PASS
Evidence:     spikes/SP-02-process-tree/evidence/run.json
Issue:        —
Retest:       G04-P3/P4 khi ghép AppContainer + shell tools
```

### SQLite (SP-03)

```text
Test ID:      G00-05-T1..T7
Requirement:  commit/reopen; crash before/after commit; idempotency; reader; sequence; sync profile
Environment:  SQLite 3.45.0 bundled, WAL/FK/busy_timeout
Procedure:    cargo run --offline -p sp03-sqlite
Expected:     all-or-nothing; committed đọc được; sequence unique; NORMAL/FULL đo được
Actual:       7/7 PASS; NORMAL=9ms FULL=65ms (7.22x)
Status:       PASS (power-loss CHƯA đo)
Evidence:     spikes/SP-03-sqlite/evidence/run.json
Issue:        profile power-loss là quyết định G02
Retest:       G02
```

### Artifact (SP-04)

```text
Test ID:      G00-05-A1..A7
Requirement:  atomic write; crash từng điểm; concurrent scanner; metadata resolve; orphan ledger
Environment:  filesystem NTFS, sha2
Procedure:    cargo run --offline -p sp04-artifact
Expected:     metadata không trỏ file chưa finalize; không dọn file đang commit
Actual:       7/7 PASS; unresolved=0; orphan rows=3
Status:       PASS
Evidence:     spikes/SP-04-artifact/evidence/run.json
Issue:        inflight marker cần process start time (PID reuse)
Retest:       G02
```

### IPC Worker (SP-05)

```text
Test ID:      G00-06-IPC-01..09
Requirement:  request/response; malformed; crash; hang; secret isolation; model mediation
Environment:  Python fixture worker stdio
Procedure:    cargo run --offline -p sp05-ipc
Expected:     host không crash; timeout hữu hạn; không key/DB authority
Actual:       9/9 PASS
Status:       PASS
Evidence:     spikes/SP-05-ipc/evidence/run.json, fixtures/ipc/**
Issue:        intelligence thật thuộc G05
Retest:       G05
```

### Security Boundary

```text
Test ID:      SEC-01..04
Requirement:  worker no provider key; worker no authority DB write; ACL/fs deny; network deny
Environment:  SP-01/SP-05
Procedure:    tổng hợp evidence đã chạy
Expected:     key_present=false; không kênh DB cho worker; write/read outside false; net denied
Actual:       4/4 PASS
Status:       PASS (DB isolation theo cấu trúc kênh; OS-level test bổ sung G05)
Evidence:     spikes/SP-05-ipc/evidence/run.json, spikes/SP-01-sandbox/evidence/run.json
Issue:        —
Retest:       G05
```

### Recording Feasibility (SP-07)

```text
Test ID:      CAP-01, CAP-02, AUD-01, AUD-02, ENC-01, ENC-02, REC-01
Requirement:  xác định khả thi WGC/D3D11/audio/encoder; ghi hardware limitation
Environment:  RTX 5060 driver 610.74, FFmpeg 8.1.2, Win11 26200
Procedure:    ffmpeg encoder list + benchmark; OS feature check; device enum
Expected:     encoder detect AVAILABLE/UNAVAILABLE/INIT_FAILED; capture chạy được
Actual:       ENC-01/ENC-02 PASS (NVENC 656ms/2s 1080p30; libx264 683ms); CAP/AUD/REC chưa chạy
Status:       2 PASS, 5 BLOCKED (deferred G11/G12) — không tuyên bố capability
Evidence:     spikes/SP-07-recording/evidence/run.json
Issue:        capture code chưa viết; không chặn coding MVP
Retest:       G11/G12
```

### Invariant Mapping

```text
Test ID:      INV-01..05
Requirement:  100/100 owner+phase+verification; evidence location; không false PASS
Environment:  review invariant-traceability
Procedure:    đếm/đối chiếu 100 dòng
Expected:     100 owner, 100 phase, 100 verification, 0 TBD, 0 false PASS
Actual:       100/100; 25 evidence, 71 planned, 4 review-required
Status:       PASS
Evidence:     docs/architecture/invariant-traceability.md
Issue:        4 review-required (redaction G01; UI-action/recording G11/G12)
Retest:       mỗi phase đóng
```

## 4. Ghi chú

- 5 BLOCKED đều thuộc recording capture (deferred, không chặn G01–G04). Không có FAIL.
- SP-06 provider live 7/7 PASS (text stream, tool call, reasoning, cancel, error shape, fixture, catalog) — evidence `spikes/SP-06-provider/evidence/run.json`; chi phí smoke ~0.00007 USD.
- SP-07 WGC/WASAPI/REC chưa chạy nên không được tính PASS.
