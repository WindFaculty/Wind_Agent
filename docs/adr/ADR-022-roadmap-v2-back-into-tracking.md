# ADR-022 — Đưa roadmap V2 trở lại tracking

- **Trạng thái:** accepted
- **Owner:** roadmap owner
- **Ngày:** 2026-10-04
- **Sửa đổi:** 2026-10-04 (bản đầu)
- **Giai đoạn sử dụng:** P0 của [`WIND_AGENT_V2.md`](../roadmap/WIND_AGENT_V2.md)

---

## 1. Vấn đề

Bản roadmap trước — [`Plan_v1.md`](../../Plan_v1.md) và các deck HTML audit — bị xoá ở
commit `5229c1a` (*"chore: remove obsolete docs, benchmarks, and generated
artifacts"*, 2026-10-03). Sau đó repo chạy được một thời gian mà không có tài liệu
lộ trình nào được track.

Điều đó tạo ra một khoảng trống cụ thể: repo có 305.036 dòng Rust, 37 crate, 20
capability, 14 migration — và **không có một con số nào** trả lời được "ứng dụng
này giải được mấy trên mấy". Hai lần chạy test gần nhất cho 2.452 xanh / 57 đỏ
trên 37/38 crate, trong đó 56 fail truy được về môi trường.

Hệ quả cụ thể: **tầng quyết định và tầng đo lường đều chưa tồn tại, nên không có
tiêu chuẩn nghiệm thu cho bất kỳ thứ gì.** Xây Decision Engine mà không có mẫu số
để so là xây không có tiêu chuẩn nghiệm thu.

---

## 2. Quyết định

**Đưa `docs/roadmap/WIND_AGENT_V2.md` trở lại tracking dưới dạng nguồn sự thật
duy nhất, theo 8 phase P0–P7.**

Bốn quyết định đi kèm, cần ghi vì chúng là phần khó nhất:

### 2.1 Ba output của Phase 0, không phải bốn

`CURRENT_STATE.md` · `BASELINE.json` · `FAILURE_TAXONOMY.md`. Roadmap ghi rõ
*"Không output thứ tư"* — để mọi phase sau đó không tự sinh thêm tài liệu trùng
lặp để tránh tranh luận không có nguồn.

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
| "JSONL trước, SQLite sau" | SQLite **đã là** primary store: 14 migration, WAL, FK, append-only |
| "`Blocked` là trạng thái sẵn có" | `TurnState` chỉ có 5 state. **`Blocked` không tồn tại** |
| "Runtime integrity đã wired production" | Quá mạnh. Đúng hơn: cơ chế fail-closed đã wired; **đường production chưa chứng nhận** |

Cả bốn đều là loại sai lệch *giảm* khả năng của repo. Một roadmap khiến người đọc
nghĩ repo yếu hơn thực tế sẽ dẫn tới quyết định tệ hơn, không tốt hơn.

---

## 4. Vì sao roadmap này là tài liệu Markdown có version control

Vì nó sẽ bị sửa theo thời gian, và sửa là phần tốn kém nhất. Ba yêu cầu kèm theo
là bắt buộc, không phải khuyến nghị:

1. **Mỗi mục mang 5 trường:** STATUS · EVIDENCE · CHANGE · METRIC · GATE.
   Không có metric = không có đo = không có baseline = **không DONE**.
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

1. **Repo phải giữ được một working tree sạch khi đo.** Mọi số trong roadmap mô
   tả một trạng thái đã commit; đo trên worktree bẩn là đo cái khác. P0.9 chốt
   việc này.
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