# P1 — review harness 2026-10-06

P0 đã đóng theo quyết định người dùng miễn hosted CI. P1 đang đo baseline
source-QA qua WindAgent bằng OpenRouter `inclusionai/ling-3.1-flash`;
worker triển khai dùng OpenCode CLI `opencode/space-bunny-free`.

## Sửa lỗi có bằng chứng

`evaluation/bench/admission.py:194` từng lọc bỏ phần tử không phải table trong
list requirements. `[7]` và list trộn table với số có thể mất dependency sai
kiểu rồi được nhận là VALID. Giữ phần tử malformed để classifier trả refusal
theo contract hiện có. Không thay disposition hoặc đáp án task.
`checks/p1-requirement-admission.log` có bốn test pass, gồm sáu malformed case,
dependency hợp lệ/vắng và dependency không có trong environment.

`evaluation/bench/run_p15_baseline.py:382` yêu cầu exit quan sát thật, verdict
`MEASURED` và selfcheck không báo vấn đề. Thiếu exit không được mặc định bằng 0.
`run_once()` giữ nguyên bytes raw artifact và ghi `.process.json` chứa exit,
thời điểm, arm và hash của artifact. `load_run_artifact()` tại dòng 297 kiểm
hash trước khi ghép process evidence. Artifact không có receipt không được
suy rằng process đã pass; artifact sửa sau đo bị từ chối.

Summary không claim `identity_consistent=true` khi không có run hợp lệ:
`evaluation/bench/run_p15_baseline.py:558` giữ UNKNOWN (`null`) ở trường hợp đó.
`checks/p1-baseline-admission.log`: 18 test pass, gồm mutation gate,
round-trip receipt, sửa artifact và exit khác 0. `checks/p1-parallel-baseline-final.log`:
tám test pass. Lượt đầu của guard parallel dùng mock read_text toàn cục,
không tạo artifact thật; đã sửa fixture sang file temp và giữ failure log cũ.

## Scope đã kiểm

`run_bench.py:2401` chạy admission trước load; classifier source-QA chỉ bật
khi có `--behavioral-oracle`. Đường mặc định kiểm coherence 33 fixture;
đường source-QA chọn 31 VALID và hai INVALID đã pin trước kết quả model.
`checks/p1-admission-integrated.log` không có failure hoặc pending.

`checks/p1-split-contract.log` đo cây repo thật 16 DEVELOPMENT / 10 REGRESSION /
7 HOLDOUT; cây fixture riêng của guard có số khác và không đại diện repo.
`checks/p1-runtime-contract.log` chứng minh runtime runner dùng binary/state
store thật và từ chối scripted/non-measurement. Đây là instrument evidence,
không phải baseline model.

`config/providers.openrouter-ling.toml` là profile riêng, không đổi provider
offline mặc định. Endpoint probe ở `evidence/v2_execution/provider-p1-ling-20261006.json`
ghi HTTP 200 và endpoint Novita; đây là khả dụng tại thời điểm probe, không là
bằng chứng routed provider hoặc billing của từng request benchmark.

## Điều kiện đóng còn lại

Chỉ nhận baseline khi đủ ít nhất ba repeat cùng source/binary/profile/harness
identity, 31/31 verdict mỗi repeat, behavioral preflight pass và mỗi task có
physical model request count dương. ERROR không được chấm thành FAIL hoặc
loại khỏi denominator để tạo score. Corpus source identifier QA này không
chứng nhận coding repair hoặc editor acceptance.

Fingerprint của `summarise()` không chứa mọi trường profile/policy/source;
live campaign còn kiểm toàn bộ `experiment_snapshot` trước/sau mỗi lượt.
Không dùng standalone summary không có campaign identity để chứng nhận một
campaign bên ngoài. Chi phí chưa chứng minh từ billing giữ UNKNOWN.
Hosted CI được người dùng miễn chạy; không claim hosted pass.

## Live diagnostic và campaign tiếp theo

Campaign Ling `20261006T103657888681Z` chạy tám worker: 3 PASS / 4 FAIL /
24 ERROR, chỉ 7/31 verdict. Đây là run bị từ chối, score null; không là baseline.
Telemetry tại raw `r1.json` ghi terminal `RATE_LIMIT`, kể cả một số turn có text
dở dang được instrument cũ chấm FAIL. Không dùng bốn FAIL này để kết luận model.

`runner/runtime_runner.py` đã bổ sung refusal khi turn Failed kết thúc bằng
provider error RATE_LIMIT/SERVICE_UNAVAILABLE/TIMEOUT/TRANSPORT được telemetry
chứng minh. Text dở dang không biến outage thành agent FAIL. Attempt lỗi đã
recover và budget failure của agent vẫn được grading theo contract hiện có.
`checks/p1-baseline-admission-final.log` ghi 20 test pass, gồm các control đó.
Không sửa raw artifact lịch sử. Campaign kế tiếp dùng một worker để giảm burst;
đổi worker count tạo điều kiện đo mới, không trộn với lượt tám worker.

Campaign một worker `20261006T104044523089Z` bị 31/31 ERROR, mỗi task có một
physical failure RATE_LIMIT, không có verdict dùng được. Probe riêng sau đó
ghi HTTP 429 với `limit_source=upstream_provider_shared_pool`, provider Novita.
Không quy lỗi này cho quota tài khoản khi chưa có bằng chứng. Baseline giữ null,
repeat 2–3 không chạy. Chờ endpoint phục hồi trước một campaign mới; không phát
lại vô hạn hoặc đổi model ngầm.

Probe `provider-p1-ling-final-availability.json` lúc 10:48 UTC trả HTTP 200;
campaign phục hồi mới `20261006T104904422050Z` vì vậy được chạy với một worker.
Kết quả vẫn thiếu coverage và bị từ chối. Tracking chi tiết ở
`evidence/v2_execution/p1/progress.json`; không cộng ba campaign đã thử thành
ba repeat hợp lệ. Không có baseline được nghiệm thu.
