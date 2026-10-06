# ADR-022 — Đưa roadmap V2 trở lại tracking

- **Trạng thái:** accepted (giữ nguyên — sửa đổi 2026-10-06 chỉ sửa **văn bản**, không đổi quyết định)
- **Owner:** roadmap owner
- **Ngày:** 2026-10-04
- **Sửa đổi:** 2026-10-04 (bản đầu) · 2026-10-06 (reconcile: mở đầu §1 thành bối cảnh lịch sử; tách ba **measurement output** khỏi **prerequisite governance**; năm trường → **sáu trường** gồm `OWNER`; thêm §9 đối chiếu số lịch sử với bản ghi canonical)
- **Giai đoạn sử dụng:** P0 của [`WIND_AGENT_V2.md`](../roadmap/WIND_AGENT_V2.md)
- **Phạm vi sửa 2026-10-06:** tài liệu Markdown trong `docs/`. ADR này **không** tạo số đo mới, **không** nghiệm thu CI, **không** thay đổi kiến trúc hay code.

> **Đọc trước khi dùng số trong ADR này.** Ba nguồn đo canonical là
> [`CURRENT_STATE.md`](../roadmap/CURRENT_STATE.md) ·
> [`BASELINE.json`](../roadmap/BASELINE.json) ·
> [`FAILURE_TAXONOMY.md`](../roadmap/FAILURE_TAXONOMY.md). ADR là **governance
> record**, không phải nguồn đo thứ hai. Số ghi trong ADR là **ảnh chụp lịch sử
> ngày 2026-10-04**, giữ nguyên để audit trail không bị xóa, và được nhãn rõ ở §9.

---

## 1. Bối cảnh lịch sử (đọc cùng §5)

> **Ghi chú 2026-10-06.** Mở đầu bản đầu của ADR này nói *"bản roadmap trước bị xoá
> ở `5229c1a`"*, *"tầng quyết định và tầng đo lường đều chưa tồn tại"* và *"56
> fail truy được về môi trường"*. **Cả ba câu sai, và §5 của chính ADR này đã
> đính chính câu thứ nhất.** Phần dưới viết lại mục đó thành bối cảnh lịch sử
> có nhãn, không phải một tuyên bố về hiện trạng. Quyết định ở §2 **không đổi**.

### 1.1 Chuyện đã xảy ra (lịch sử, 2026-10-03 → 2026-10-04)

- Tài liệu kế hoạch **thế hệ trước** (`Plan_v1.md` và deck HTML audit) bị dọn đi
  ở commit `5229c1a`. `docs/roadmap/` **không** bị đụng tới; roadmap V2 được
  **thêm vào** ở `16956cd`. Chi tiết và lệnh kiểm lại: §5.
- Sau đó repo tiếp tục chạy. Việc thiếu một tài liệu lộ trình được track là
  đúng; nhưng suy ra từ đó rằng *"tầng quyết định và tầng đo lường đều chưa tồn
  tại"* là **suy diễn không có bằng chứng**, vì nó được rút ra từ một lần grep tên
  symbol chứ không phải từ call path.

### 1.2 Các con số của ngày 2026-10-04 (lịch sử, KHÔNG phải hiện trạng)

| Số ghi trong ADR bản đầu | Nguồn gốc | Trạng thái sử dụng được hôm nay |
|---|---|---|
| 305.036 dòng Rust | `BASELINE.json.size.rust_physical_lines_total` | Snapshot có worktree bẩn, không đo lại trên checkout hiện tại |
| 37 crate | `CURRENT_STATE.md` §2 | **Còn mâu thuẫn với chính BASELINE**: `size.workspace_members = 38` còn `current_inventory.size.workspace_members = 37`. Reconcile là P0.9, xem roadmap `:192` |
| 20 capability | `BASELINE.json.size.capability_manifests` | Giữ nguyên |
| 14 migration | `BASELINE.json.historical_persistence[0]` | Lịch sử. Bản ghi hiện tại ghi 16/39/46, xem §9 |
| 2.452 xanh / 57 đỏ trên 37/38 crate | `BASELINE.json.test_runs[rust_remaining]` | Run lịch sử, exit 124, có completeness proof |
| **56 fail truy được về môi trường** | ADR bản đầu | **STALE — sai.** Partition đã audit: **48 environment / 1 code / 7 WIP / 1 UNKNOWN = 57** (`FAILURE_TAXONOMY.md:40-42,92-105`). `FAILURE_TAXONOMY.md:270` cũng còn câu 56/57 cũ và không được dùng làm kết luận |

### 1.3 Kết luận đúng, và cách nó được đo

Điều duy nhất §1 của bản đầu nói mà vẫn đúng là: **repo không có một con số nào
trả lời được "ứng dụng này giải được mấy trên mấy"**. Đó là khoảng trống thật, và
nó là lý do roadmap này tồn tại.

Nhưng nó phải được nói với đúng phạm vi:

- `X = 1.0` trong [`BASELINE.json.benchmark_phase1`](../roadmap/BASELINE.json) là
  `is_model_measurement: false`, `score_kind: local_deterministic_pass_rate` —
  **software correctness**, không phải năng lực agent.
- Baseline năng lực agent là **UNKNOWN / BLOCKED**, chưa được nghiệm thu.
- **Không** dùng một grep symbol bằng 0 để kết luận "tầng đo lường không tồn tại".
  Bảng review ở [`WIND_AGENT_V2.md:121-133`](../roadmap/WIND_AGENT_V2.md) đã
  đính chính đúng điều này: telemetry có EMA/sample count, harness có loader,
  profile tracker có store key theo `model_id`. Audit ground-truth 2026-10-06
  mở lại từng call path thay vì đếm symbol, và kết quả nằm ở
  [`evidence/v2_execution/p0/absence-review.json`](../../evidence/v2_execution/p0/absence-review.json).
- Vì vậy `p2`/`p4` (Decision Engine, AUTO) vẫn là **proposal**. Quyết định
  "không suy WIRED từ IMPLEMENTED" ở roadmap §4 là đúng và ADR này giữ nguyên nó.

---

## 2. Quyết định

**Đưa `docs/roadmap/WIND_AGENT_V2.md` trở lại tracking dưới dạng nguồn sự thật
duy nhất, theo 8 phase P0–P7.**

Bốn quyết định đi kèm, cần ghi vì chúng là phần khó nhất:

### 2.1 Ba **measurement output** của Phase 0, cộng một **prerequisite governance**

Ba output đo lường canonical:

- [`CURRENT_STATE.md`](../roadmap/CURRENT_STATE.md)
- [`BASELINE.json`](../roadmap/BASELINE.json)
- [`FAILURE_TAXONOMY.md`](../roadmap/FAILURE_TAXONOMY.md)

Roadmap ghi rõ *"Không output thứ tư"* — để mọi phase sau đó không tự sinh thêm
tài liệu trùng lặp để tránh tranh luận không có nguồn.

**Đính chính 2026-10-06 — không phải bốn, nhưng cũng không phải ba-thuần.**
Trước đây ADR này viết *"ba output, không phải bốn"* mà không nói **ADR-022
là gì**, nên một tài liệu thứ tư dễ hiểu nhầm là output thứ tư. Phân loại đúng:

| Loại | Mục | Vì sao phân loại thế |
|---|---|---|
| **Measurement output** | `CURRENT_STATE.md` · `BASELINE.json` · `FAILURE_TAXONOMY.md` | Chứa số đo. Đây là ba nguồn sự thật duy nhất về hiện trạng. |
| **Governance prerequisite** | ADR-022 (file này) | Ghi *quyết định* và *tiền đề*, không ghi số. Nó là điều kiện để roadmap được track, **không** phải nơi số đo được ghi. |
| **Raw log evidence** | `audit/2026-10-03/rust_remaining.log` · `evidence/p00/adapters/run.log` | Log thô mà hai record trên tóm lược. Không phải tài liệu, và không phải nguồn kết luận: đọc log là **bước kiểm chứng cuối** của một tuyên bố đã ghi. |

Nghĩa là: ba measurement output, **một** governance prerequisite, và log thô làm
bằng chứng kiểm chứng. Không có output thứ tư.

### 2.2 File HTML là sản phẩm sinh ra, không phải nguồn

`wind_agent_v2_roadmap.html` do `python scripts/render-v2-roadmap.py` sinh. Sửa
tay nó là sửa thứ sẽ mất ngay lần regenerate kế tiếp. Markdown là nguồn sự thật.

### 2.3 Benchmark đi trước Decision Engine, và điều này bắt cứng

Phase 1 chặn Phase 2. Đây là điều khoản buộc của roadmap, không phải sở thích
thứ tự. Nếu thời gian không cho phép làm hết, **giữ Phase 1 và dừng** còn hơn làm
Phase 2 trước rồi không có cách biết nó có ích hay không.

### 2.4 Mọi tuyên bố phải truy được về `file:line` đã mở đọc

Không phải quy tắc hình thức. Repo này đã ghi 9 lần rút lại tuyên bố sai trong
[`docs/audit/correction-log.md`](../audit/correction-log.md), và chính roadmap V1
sinh thêm 3 lần nữa trong lúc soạn — tất cả đã ghi ở `BASELINE.json.known_correction`.

---

## 3. Vì sao không chỉ dựng lại `Plan_v1.md`

Bản cũ có 22 mục và **4 giả định sai** — điều này đủ để ghi tên:

| `Plan_v1.md` nói | Thực tế |
|---|---|
| "Không tái tạo 38 crate, bắt đầu 8–12 crate" | Cấu trúc hexagonal + `CAPABILITY.toml` **đang chạy và có gate**. Dựng cây mới = vứt hệ thống catalog đã hoàn thiện |
| "JSONL trước, SQLite sau" | SQLite **đã là** primary store: WAL, FK, append-only. *(Số "14 migration" trong bản đầu là ảnh chụp 2026-10-03; xem §9.)* |
| "`Blocked` là trạng thái sẵn có" | `TurnState` chỉ có 5 state. **`Blocked` không tồn tại** |
| "Runtime integrity đã wired production" | Quá mạnh. Đúng hơn: cơ chế fail-closed đã wired; **đường production chưa chứng nhận** |

> **Lưu ý 2026-10-06.** Bốn dòng này được đối chiếu lại với
> [`WIND_AGENT_V2.md:139-144`](../roadmap/WIND_AGENT_V2.md) (bảng "1.1 Bốn giả
> định sai của bản roadmap cũ"). Bốn mục đó vẫn là câu chữ của ADR này.
> `Plan_v1.md` **đã bị xoá** ở `5229c1a` (§5), nên câu nó *nói* gì không thể mở
> lại để kiểm ở phiên này — nó là ghi nhận của tác giả ADR, giữ nguyên, không
> phải trích dẫn đã kiểm lại. Riêng dòng `TurnState` thì đã kiểm: `Blocked` không
> tồn tại trong `agent/wind-agent/src/domain/state.rs:15-24`, năm state là
> `CREATED / RUNNING / COMPLETED / CANCELLED / FAILED`.

Cả bốn đều là loại sai lệch *giảm* khả năng của repo. Một roadmap khiến người đọc
nghĩ repo yếu hơn thực tế sẽ dẫn tới quyết định tệ hơn, không tốt hơn.

---

## 4. Vì sao roadmap này là tài liệu Markdown có version control

Vì nó sẽ bị sửa theo thời gian, và sửa là phần tốn kém nhất. Ba yêu cầu kèm theo
là bắt buộc, không phải khuyến nghị:

1. **Mỗi mục mang 6 trường:** STATUS · OWNER · EVIDENCE · CHANGE · METRIC ·
   GATE. Không có metric = không có đo = không có baseline = **không DONE**.

   > **Đính chính 2026-10-06.** Bản đầu của ADR này ghi **5 trường**
   > (STATUS · EVIDENCE · CHANGE · METRIC · GATE) và roadmap khi đó cũng vậy.
   > Roadmap hiện tại đã thêm `OWNER`:
   > [`WIND_AGENT_V2.md:167-169`](../roadmap/WIND_AGENT_V2.md) — *"Mỗi mục mang 6
   > trường: STATUS · OWNER · EVIDENCE · CHANGE · METRIC · GATE. OWNER là
   > capability chịu trách nhiệm theo catalog, không phải một người đã nhận việc."*
   > Phase 6 giữ `OWNER: USER` (delegation là WIP của chủ sở hữu). **Sáu trường
   > là contract hiện hành**; "5 trường" ở đây là ảnh chụp của bản roadmap cũ và
   > không được dùng để đánh giá item nào.
2. **Số phải kèm phương pháp đo.** "40 bảng SQLite" và "48 index" sai vì đếm
   số lệnh `CREATE` thay vì số *tên* đã tạo — `0010` dựng lại `control_executions`
   nên bảng đó và 3 index của nó bị viết hai lần; "294.036 dòng" sai vì bỏ sót
   `spikes/` và `tests/`. Nguyên nhân chung: **đếm mà không ghi phương pháp.**
   Bài học bổ sung: phương pháp ghim cũng phải đúng. Lý do từng được ghim cho
   phần bảng là "đếm trùm `CREATE TABLE IF NOT EXISTS`" — chuỗi đó xuất hiện
   **0 lần** trong `migrations/sqlite/*.sql`, nên nó không thể là nguyên nhân
   của bất cứ sai lệch nào. Số đúng là 38 bảng + 44 index, lấy bằng cách apply
   14 migration vào SQLite thật rồi đọc `sqlite_master`.
3. **Phân biệt 0 thật với 0 rỗng.** Số 0 vì model làm sai khác số 0 vì không có
   request nào tới ngoài.

---

## 5. Đính chính lịch sử: `5229c1a` không xoá roadmap

Mục P0.10 trong roadmap viết *"`5229c1a` xoá roadmap khỏi tracking"*. **Câu đó
sai, và tôi đã kiểm lại thay vì sao chép:**

```text
git show --name-status 5229c1a
  D  Plan_v1.md
  D  artifacts/arch-analysis-2026.html
  D  artifacts/feature-validation/...
  (không xoá gì dưới docs/roadmap/)

git log --diff-filter=A -- docs/roadmap/WIND_AGENT_V2.md
  16956cd  docs(roadmap): add V2 brownfield roadmap with measured baseline
```

`5229c1a` xoá tài liệu kế hoạch **thế hệ trước** (`Plan_v1.md`, deck HTML audit).
`docs/roadmap/WIND_AGENT_V2.md` được **thêm vào** ở `16956cd`, *sau* `5229c1a`.

Nên ADR này lập luận từ lịch sử thật: roadmap thế hệ cũ bị dọn đi, roadmap thế hệ
mới được thêm vào có chủ đích. Không có lần nào roadmap bị "xoá khỏi tracking rồi
đưa lại".

Đây là mẫu lỗi đã xảy ra: sao chép `file:line` từ tài liệu kế hoạch vào tài liệu
mới mà không mở đọc lại. `docs/audit/correction-log.md` có tiền lệ.

---

## 6. Hệ quả

1. **Phạm vi worktree khi đo phải được chốt rõ.** P0.9 cho phép tree sạch hoặc
   snapshot dirty có SHA, danh sách path và hash source. Không revert WIP để
   tạo một trạng thái sạch giả; không mô tả số của dirty snapshot là số của commit.
2. **Mỗi phase có exit gate bằng số**, không bằng cảm giác. Phase 1 cần oracle
   100% *trước* khi bất kỳ con số agent nào có ý nghĩa.
3. **CI phải chạy được benchmark** (P1.6) — không có job bench thì "harness hỏng"
   chỉ lộ ra khi ai đó tình cờ chạy tay, tức là sẽ không bao giờ.
4. **Phase 6 (Delegation) là WIP của chủ sở hữu.** Ghi vào roadmap để thấy vị trí,
   không phải để nhận việc.

---

## 7. Invariants liên quan

| Invariant | Nguồn | Ảnh hưởng tới ADR này |
|---|---|---|
| Capability catalog là nguồn sự thật duy nhất | 20 `CAPABILITY.toml` + gate `--check` | Quyết định 2.3: Phase 1 trước, vì benchmark phải đo trên cây đã có gate |
| Fail-closed là hành vi đúng | `config/policy.toml:10` | 25 fail là cờ deny **đang chạy**, không phải bug. ADR này cấm dùng chúng làm lý do bỏ roadmap |
| Mọi tuyên bố có `file:line` | `docs/audit/correction-log.md` | Quyết định 2.4 |
| Không tắt cờ deny để test xanh | `FAILURE_TAXONOMY.md` §4.2 | P0.8 phải chọn giữa 3 lựa chọn, lựa chọn 3 bị loại |

## 8. CI benchmark ba tier (2026-10-05)

`evaluation/bench/ci_tiers.py` khai báo population và ceiling; guard
`evaluation/bench/runner/check_ci_tiers.py` kiểm budget NaN/infinity, task thiếu,
split không hợp lệ và credential vắng. Không thay đổi các gate hiện có.

| Tier | Trigger | Population hiện tại | Giới hạn | Phép đo |
|---|---|---|---|---|
| smoke | PR/push, offline | 7 fixture VALID, split 3/3/1 | 5–10 task, 15 phút | Oracle instrument, không có agent score |
| nightly | Cron, offline | 31 fixture VALID, split 15/9/7 | 30–100 task, 120 phút | Oracle instrument, không có agent score |
| release | Dispatch thủ công, bật input riêng | 31 fixture VALID, 3 repeat | 360 phút tổng | Runtime source-QA, cần profile/model/provider ghim và secret riêng |

Smoke chứa một fixture HOLDOUT vì loader hiện có bắt cả ba split không rỗng.
Smoke/nightly không gọi model nên không dùng HOLDOUT để tuning. Release dùng
HOLDOUT cho đánh giá thủ công; không biến kết quả thành vòng tuning tự động.

Secret `WIND_BENCH_OPENROUTER_API_KEY` chỉ được truyền qua environment của job
release, tên biến runtime là `OPENROUTER_API_KEY`; profile phải nằm trong
`config/`, model/provider/credential reference phải khớp. Vắng credential,
binary hoặc profile hợp lệ thì từ chối chạy, không hạ xuống oracle-only.
Corpus này là **source-QA**, chưa đủ để tuyên bố parity coding tổng quát.

Evidence local: `evidence/v2_execution/ci/smoke.json` có 54/54 gate check,
7/7 fixture coherent; `nightly.json` có 241/241 gate check, 31/31 coherent.
Cả hai là `ORACLE_ONLY`, agent score null. Working tree khi đo là dirty và
không thay thế baseline đã commit. Hosted workflow và paid release chưa được
chạy trong thay đổi này; trạng thái nghiệm thu tương ứng **NOT_VERIFIED**.

## 9. Phạm vi số liệu hiện tại và lịch sử

Các số ở §1.2 và phép apply 14 migration ở §4 là lịch sử. Số hiện tại đọc ở
`BASELINE.json.current_inventory`, `BASELINE.json.persistence` và record P0 mới;
không trộn hai phương pháp LOC hoặc cộng những test run có phạm vi trùng nhau.
`scripts/capture-v2-ground-truth.py` đếm LF trong mười vùng source/test, ghi hash
từng file Rust và apply toàn bộ migration vào SQLite rồi đọc `sqlite_master`.
Snapshot P0 dirty được giữ tại `evidence/v2_execution/p0/initial-ground-truth.json`.
Các raw log và JSON hỗ trợ kiểm chứng ba output canonical, không tạo thêm nguồn
kết luận song song. Hosted CI chỉ được ghi đạt khi có artifact của runner thật.

### Quyết định người dùng 2026-10-06

Người dùng yêu cầu: “không cần test ci, bạn tiến hành đóng phần p0 rồi thực hiện tiếp p1”.
P0 đóng theo phạm vi ground truth local đã đo; hosted CI là **WAIVED_BY_USER**,
không phải PASS. Giữ nguyên 11 failure Rust và các diagnostic fmt/clippy đã ghi.
Hủy đề xuất publish snapshot để chạy CI; không commit/push hoặc kích hoạt workflow.
Quyết định lưu tại `evidence/v2_execution/p0/user-decision.json` và được
`scripts/reconcile-p0-ground-truth.py` áp dụng khi tái sinh canonical outputs.
