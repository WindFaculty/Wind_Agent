# `evaluation/baselines/` — số đo đã ghim

Thư mục này là **identity của một lần đo**, không phải kết quả của nó.
Một file ở đây trả lời duy nhất câu hỏi: *số này được đo bởi cái gì, trên cái
gì, lúc nào?* Kết quả (solved/N, Wilson 95%, variance, task đỏ) nằm ở
[`../reports/`](../reports/).

Roadmap V2 đặt convention này ở `docs/roadmap/WIND_AGENT_V2.md:236-237`.

## Bố cục

```text
baselines/p15/<campaign-UTC>/
├─ <instrument>-<model>-identity.json    # ghim: harness, subset, binary, git, model
├─ <instrument>-<model>-r<N>.json       # artifact gốc của từng run, do run_bench.py ghi
reports/p15/<campaign-UTC>/
├─ preflight.json                      # trạng thái gate và lý do chặn
├─ oracle-preflight.json               # host oracle chạy trước agent
└─ <instrument>-<model>-summary.json    # raw count, Wilson mỗi run, spread, cost, latency
```

Sinh bằng `python evaluation/bench/run_p15_baseline.py`. **Không sửa tay** file
nào ở đây: mỗi byte đều là bằng chứng, và bằng chứng bị sửa là bằng chứng không
còn đúng.

`--dry-run` chạy host oracle, không gọi provider; exit 1 khi gate thiếu evidence.
Mỗi campaign dùng thư mục riêng để không ghi đè baseline cũ. Live run chỉ bắt đầu
khi coverage VALID đầy đủ và behavioral oracle đạt mọi task. Coherence xanh
không đáp ứng behavioral oracle. Không thêm cờ bỏ qua gate để lấy số.

Promotion còn kiểm từng verdict có request thật, score khớp raw solved/VALID,
arm và population khớp pin. Run không đạt không vào summary; lỗi đầu tiên dừng
repeat protocol, exit 1. Snapshot băm harness, admission, manifest, runner,
dataset, config và binary được kiểm trước/sau mỗi repeat; đổi identity thì chặn.

## Population `source-qa-v2`

Corpus hiện có hỏi tên identifier trong source, chưa đo sửa code tổng quát.
V2 đính chính getter history của Compaction thành `PackBudget::history_cap`
theo câu hỏi và source, thêm probe `history_never_exceeds_its_declared_share`.
V1 đã đặt nhầm `ContextLimits::available_input_tokens` (budget toàn request);
artifact cũ giữ nguyên, xem `docs/audit/correction-log.md`.
Contract trong `evaluation/bench/source_qa.py` tách đáp án của câu hỏi khỏi
`scenarios.expected` lịch sử, cấp đúng source crate cho từng task và chạy các
Rust behavioral probe độc lập model. Probe phải thực sự chạy ít nhất một test,
đúng selector và exit 0; source attestation riêng không đủ để qua gate.

Admission trên cả corpus 33 task ghi **31 VALID, 2 INVALID_TASK** trước khi gọi
model. `WA06-CODEINTEL-01` hỏi symbol revalidation nhưng implementation chỉ xử
lý `GenericFact`; `WA09-PROMOTION-01` giả định observation window và rollback
sau promotion chưa có trong supervisor. Hai câu hỏi vẫn giữ nguyên trong corpus,
với reason và digest pin; thay câu hỏi phải audit lại. Ba task evolution, Unity,
Unreal được đưa trở lại VALID với source scope và oracle tương ứng.

Sinh subset bằng `python evaluation/bench/build_task_subset.py --source-qa --out evaluation/bench/tasks-source-qa`.
Manifest `tasks-source-qa.manifest.json` ghi 15 DEVELOPMENT, 9 REGRESSION,
7 HOLDOUT. Coverage nghiệm thu là 31/31 VALID; 31/33 mô tả corpus ban đầu và
không được gọi là 100%. Các fixture Unity/Unreal không thay thế acceptance trên
editor thật. Snapshot còn băm source Rust, Cargo manifests và corpus gốc.

## Một số không bao giờ được gộp

`runtime` và `agent` là **hai máy đo khác nhau**, trả lời hai câu hỏi khác nhau:

| instrument | câu hỏi | `score_kind` |
|---|---|---|
| `runtime` | `wind.exe` dẫn model thì có đọc được source không | `runtime_path_pass_rate` |
| `agent` | vòng lặp tool Python (grep/read_file) có đọc được source không | `agent_tool_loop_pass_rate` |

Số của chúng **không so với nhau và không trung bình chung**. Một số trung bình
của hai số ấy mô tả không phải hệ thống nào cả. Chúng nằm ở hai file summary
riêng, khác tên, khác nhãn — đó là cố ý.

## Điều một file `identity.json` phải ghim

| trường | vì sao |
|---|---|
| `harness_sha256` | harness tự băm chính nó; hai run khác harness là hai thí nghiệm khác nhau |
| `subset_manifest_sha256` | population phải đúng 31 VALID đã admission, không chọn task sau khi nhìn model output |
| `wind_exe.sha256` | harness không băm binary nó đo; hai build khác nhau không được trộn |
| `git_commit` + `git_dirty` | commit không nói câu được gì đã làm bẩn |
| `provider_config_sha256` | access policy và deadline nằm trong config, không nằm trong code |
| `verdict_label: PRELIMINARY` | xem bên dưới |

## Vì sao `PRELIMINARY` là mặc định

Roadmap nói rõ (`:428-435`): *N ≥ 30 là coverage floor có thể cấu hình, không bảo
đảm statistical power*, và *không kết luận mạnh từ 1/10 vs 2/10*.

30 task nhị phân cho khoảng tin ±15 điểm phần trăm. Một số và một số khác chỉ
khác nhau ở vài task thì **khoảng tin của chúng chồng nhau** — và nếu các lần
chạy cho ra cùng điểm nhưng *khác task*, thì chúng còn chưa được "ổn định" cho
dù điểm bằng nhau. `summary.json` ghi cả hai: `run_rate_spread` **và**
`all_runs_agree_on_task_set`. Chỉ điểm giống nhau là bằng chứng yếu hơn người
ta tưởng.

Các repeat dùng cùng arm và cùng task; `pooled_n` là số lượt quan sát, không phải
số task độc lập. Wilson 95% được tính riêng mỗi run; `pooled_wilson95 = null`
để không làm khoảng tin hẹp giả bằng cách coi repeat là task mới.

Runtime đọc `model_request_attempts` join `model_requests` theo `turn_id`, trước
khi xoá workspace. `actual_model_request_count` là số physical attempt của
provider thật; `provider_calls_made` vẫn chỉ đếm verdict. Cost/token thiếu là
`null`, không suy giá từ tên model; cost/solved khi solved=0 cũng là `null`.
Latency, tool calls và cost được lưu theo task trong artifact gốc và summary.

Turn tool-only hết model/tool call budget là failure của agent khi có ít nhất
một physical request thành công tới model thật, assistant row không có prose
và reason/counter runtime khớp. Runner vẫn chấm `passed=false`; không loại task
đó chỉ vì thiếu text. Timeout provider, thiếu assistant row, text block rỗng
hoặc thiếu telemetry vẫn không được biến thành failure giả. Metrics ghi thêm
`successful_model_request_count` để phân biệt request đã gửi với response thật.

Campaign `20261005T120445526010Z` gọi KiraAI thật sau khi người dùng cho phép,
nhưng chỉ có 29/31 usable verdicts (19 PASS, 10 FAIL); Skills hết request
deadline, Unreal hết tool budget và cả hai không có prose. Protocol dừng sau
run 1; baseline X vẫn `null`. Artifact giữ nguyên, không chấm bù để promote.
Sửa runner sau campaign cần identity mới và cả 3 repeats mới. Preflight sau sửa
ở `../reports/p15/20261005T132259222790Z/` đạt oracle 31/31, không gọi provider.

## Sửa các ca đỏ sau run đầu

Source QA nay provision `tools.read_only = true`; runtime lọc schema và kiểm
cả dispatch/resume, nên câu hỏi identifier dùng `grep_text`/`read_file` thay
cho process. Quy tắc verification của coding task có tác động vẫn giữ nguyên.
Budget tool tính tiến triển theo batch có thực thi thành công; một lần đọc lỗi
hoặc trùng không xoá tiến triển cả batch. Batch không có thực thi thành công
không gia hạn credit cho batch tiếp; mọi call vẫn bị tính, ceiling vẫn hữu hạn.

Crate index của host chỉ dùng Cargo manifests tracked trong checkout hiện tại;
worktree cục bộ không được che source thật. Snapshot băm tất cả `config/*.toml`.
Artifact mới giữ nguyên câu trả lời đầy đủ, reason và diagnostics theo turn
(tool name/status/receipt/hash, model attempt outcome/error/latency), không sao
chép tool arguments hay credential. ERROR vẫn không phải usable verdict.

`run_p15_remediation.py --from-run <artifact-r1> --dry-run` kiểm oracle và ghim
12 ca FAIL/ERROR đã lộ. Bỏ `--dry-run` sẽ gửi prompt/source tới provider thật
và có thể tốn phí; phải có quyền riêng cho lượt remediation. Kết quả nằm trong
campaign mới, luôn `baseline_accepted=false`, `score=null`. Các ca HOLDOUT đã
đọc khi sửa là exposed regressions, không phải holdout mới. P1.5 vẫn cần đủ
protocol 3 repeats mới nếu muốn nghiệm thu baseline sau khi đổi instrument.

Lượt remediation `20261005T144241158260Z` được người dùng cho phép và chạy đủ
12 ca: 9 PASS/3 FAIL/0 ERROR theo v1; adjudication offline v2 sửa riêng key
Compaction thành 10 PASS/2 FAIL. Research và Skills chưa giải được ở lượt đó.
Sau sửa batch/guidance, unit/runtime tests xanh và preflight v2 31/31. Người
dùng đã cấp quyền bổ sung; [recheck `20261005T152925304643Z`](../reports/p15/20261005T152925304643Z/results.md)
hoàn tất: Skills PASS, Research FAIL, 0 ERROR. Cả hai turn Completed, mỗi ca
6 tool call; Research nhầm `VerificationResult` của SDK với `Verdict` của
report. Có 10 physical attempts (8 success, 2 TIMEOUT), cost `null`.
Không gộp hai campaign thành một run hoặc promote baseline.

## Credential

Không có file nào ở đây chứa credential. `config/providers.kira-mimo.toml` chỉ
mang `credential_ref = "env://KIRAAI_API_KEY"` — một **tham chiếu**. Giá trị nằm
trong biến môi trường của shell và không bao giờ được script này đọc vào output.
