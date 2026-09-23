# WindAgent — Kế hoạch hoàn thiện sản phẩm và tích hợp Decider-2B v10

Ngày cập nhật: 23/09/2026  
Baseline được đọc: `WindFaculty/Wind_Agent@49c007f26848fa0b3566cbe7d208a03f183e0578`  
Tài liệu nguồn: `Đã dán markdown (1)(20260922-183451).md` (kế hoạch v3)  
Trạng thái: kế hoạch triển khai; chưa phải báo cáo đã thực thi hoặc xác nhận PASS.

## 1. Quyết định chính

Tích hợp `Mapika/decider-2b` v10 vào vòng lặp điều khiển Edge và UI desktop, nhưng chỉ với vai trò **bộ chọn hành động từ một tập ứng viên hữu hạn**. Decider không thay agent chính, không tự lập kế hoạch dài hạn, không phát sinh lệnh tùy ý và không được quyền bỏ qua policy/approval.

Luồng trách nhiệm:

- Agent chính: hiểu mục tiêu, chia bước, tạo subgoal, xử lý ngoại lệ và quyết định khi cần reasoning nhiều bước.
- Browser/UI adapter: quan sát DOM hoặc UI Automation, chuẩn hóa trạng thái và tạo action candidates có target identity cụ thể.
- Decider-2B v10: trả phân phối xác suất trên các candidates đã được phép.
- Policy gate: kiểm quyền, mức rủi ro, lease, freshness, approval và confidence policy.
- Executor: CDP/Playwright hoặc Windows UIA thực thi đúng candidate được chọn.
- Verifier: đọc lại DOM/UI/server oracle để xác nhận effect; không dùng “đã click” làm bằng chứng thành công.

```mermaid
flowchart TD
    A["Agent subgoal"] --> B["Observe DOM or UIA"]
    B --> C["Generate ≤10 candidates"]
    C --> D["Deterministic policy filter"]
    D --> E["Decider-2B v10"]
    E --> F{"Confidence and risk gate"}
    F -->|allowed| G["Execute one bounded action"]
    F -->|uncertain| H["Reobserve, main model, or user"]
    G --> I["Verify postcondition"]
    I -->|not complete| B
    I -->|complete| J["Return durable receipt"]
```

### Điều không được hiểu sai

`decider-2b` v10 là model text decision/classification, không phải model nhìn ảnh và không sinh văn bản. Nó phải nhận DOM/accessibility/UIA state đã cấu trúc. Không đưa screenshot vào model này rồi kỳ vọng nó xác định tọa độ.

Model card chỉ công bố kết quả browser trên 22 MiniWoB++ click-only tasks với elements được biểu diễn bằng text. Typing, scrolling, website thật và Windows desktop chưa được chứng minh. Vì vậy browser click phải rollout trước; form, scroll và desktop phải qua shadow/canary riêng.

Confidence của model không phải security boundary. Hành động xóa dữ liệu, gửi tin, mua hàng, thanh toán, cấp quyền, nhập secret, publish hoặc submit không thể tự động được phép chỉ vì confidence cao.

## 2. Hiện trạng commit 49c007f và tác động tới kế hoạch

Commit đã bổ sung:

- `apps/desktop-app`: Tauri v2, frontend HTML/CSS/JS tĩnh, dùng view model/control client hiện có.
- Lifecycle host/router, stable/beta namespace, credential reference, mission/runs/settings và diagnostic export.
- ADR-020 chốt renderer không sở hữu DB, scheduler hoặc provider key.
- Acceptance process cho P04.

Nhưng P04 **chưa PASS**:

| Evidence tại commit | Kết quả | Kết luận |
|---|---:|---|
| `p04_desktop_alpha` | 5 pass, 1 ignored | Chưa chạy live acceptance trong suite chuẩn |
| P04-A02 live | FAIL: `User not found.` | Coding live qua app chưa nghiệm thu |
| Full workspace regression retry | FAIL, exit 101 | `wind-desktop-app` thiếu dependency policy |
| Test A01 | Đi qua `AppCore`, không chứng minh người dùng mở app bundle từ shortcut | Product acceptance GUI vẫn phải chạy |

Do đó phải thêm **P04R** trước Decider. Không đổi kết quả đỏ thành “environment pass” nếu chưa chứng minh root cause và chạy lại candidate mới.

### Cập nhật nghiệm thu 23/09/2026

P04 được đánh dấu **FAIL** theo run `artifacts/product-completion/P04/20260922T211811Z-49c007f-dirty/`. Kết quả này thay trạng thái theo dõi của P04, không sửa bằng chứng lịch sử tại commit `49c007f`: dependency-direction đã pass, nhưng full workspace có 1.710 pass, 43 fail, 8 ignored; AppContainer không tạo được profile dưới token `CodexSandboxOffline`; GUI chưa có NSIS installer; A02 chưa chạy live. Nguyên nhân gốc ở mức tài nguyên của HRESULT `0x80070002` vẫn `UNKNOWN`. Candidate còn dirty, nên HEAD không đại diện cho mã đã chạy. `cause-analysis.md`, `acceptance-results.json` và `candidate-manifest.json` của run trên là bằng chứng chi tiết.

P04R đã có candidate sạch `db6c0e88c4a332e29314403d4062c0088add0159` và build locked PASS, nhưng gate tổng thể vẫn **FAIL**; chưa được gắn nhãn `DESKTOP_CODING_ALPHA`. Run mới nằm tại `artifacts/product-completion/P04R/20260922T222111Z-db6c0e8/`: 173 test binaries hoàn thành, 1.708 pass, 45 fail, 8 ignored. A02 còn đỏ; A03–A05 chưa có bằng chứng nghiệm thu bắt buộc. Kết quả P04 trước đó chỉ là đầu vào điều tra.

## 3. Phạm vi v4 và lộ trình cập nhật

Các phase P00–P03 giữ mục tiêu và gate của v3. P07–P14 cũ giữ nguyên nội dung chức năng, nhưng chỉ được mở khóa sau các gate mới dưới đây.

| Phase | Bàn giao | Trạng thái/đổi mới |
|---|---|---|
| P00–P03 | Baseline, durable execution, provider, integration dispatch | Giữ v3 |
| P04R | Sửa candidate desktop tại `49c007f` | Mới; bắt buộc trước mọi rollout UI |
| P05D | Local Decision Runtime + Decider shadow mode | Mới |
| P05 | VS Code + Windows UIA dùng Decider có kiểm soát | Sửa lớn |
| P06 | Edge/CDP thật + Decider browser rollout | Sửa lớn |
| P07–P14 | Recorder, COURSE, FILM, scheduler, Unity, evolution, release | Giữ mục tiêu v3; bổ sung regression Decider |

Không tích hợp Decider vào router provider hiện tại. Router xử lý provider LLM, retry, quota và budget; Decider là local decision service với lifecycle/health riêng. Gộp hai loại request sẽ làm sai accounting, timeout và failure taxonomy.

## 4. P04R — Khóa lại Desktop Coding Alpha

### Công việc

1. Thêm dependency policy cho `wind-desktop-app` theo architecture checker; không thêm debt allowlist chỉ để làm test xanh.
2. Điều tra lỗi live `User not found.` từ provider/account/model/endpoint; ghi request ID và response đã redact.
3. Pin model live hợp lệ, chạy lại bug-fix qua app core, verifier và durable delivery.
4. Build Tauri bundle sạch, tạo shortcut, mở bằng thao tác người dùng và hoàn tất onboarding trên Windows 11.
5. Chạy lại `cargo test --workspace --locked`; tách compile duration khỏi test timeout.
6. Tạo manifest mới với candidate SHA; không dùng evidence PASS của SHA cũ để đóng SHA mới mà không rerun vùng ảnh hưởng.

### Acceptance

| ID | Thao tác | Oracle bắt buộc |
|---|---|---|
| P04R-A01 | Build locked từ clean worktree | Exit 0; binary hash và SHA rõ |
| P04R-A02 | Full workspace regression | Exit 0; không MissingPolicy, không test đỏ |
| P04R-A03 | Mở bundle từ shortcut | Cửa sổ Tauri thật; onboarding/host status hoạt động |
| P04R-A04 | Giao live coding bug-fix | File đúng, verifier exit 0, durable delivery đọc lại được |
| P04R-A05 | Kill renderer rồi mở lại | Không tạo execution thứ hai; kết quả phục hồi đúng |

Gate: tất cả A01–A05 PASS. Sau đó mới gắn nhãn `DESKTOP_CODING_ALPHA`.

| P04R status sau run `db6c0e8` | Verdict | Bằng chứng/trở ngại |
|---|---|---|
| A01 clean build | PASS | Candidate SHA `db6c0e8`, worktree sạch; locked release build exit 0; ba binary có SHA-256 trong manifest |
| A02 full regression | FAIL | Full run trên cùng SHA: 1.708 pass, 45 fail, 8 ignored; architecture policy/file size/module boundaries đã pass nhưng AppContainer, credential và các luồng CLI/host/runtime còn đỏ |
| A03 shortcut/Tauri | BLOCKED | Chưa có Tauri CLI/NSIS installer hoặc quan sát cửa sổ thật |
| A04 live bug-fix | BLOCKED | Log cũ chỉ có `User not found.`; thiếu response/request ID đã redact; provider DNS không khả dụng và chưa có giới hạn cost/request/token được phê duyệt |
| A05 renderer recovery | BLOCKED | Chưa có bundle để kill/reopen renderer thật |

## 5. P05D — Decision Runtime cho Decider-2B v10

### 5.1. Model và artifact pinning

Baseline nghiên cứu: `Mapika/decider-2b`, Apache-2.0, Qwen3.5-2B-Base, khoảng 1.88B tham số; model card ghi repository hiện giữ v10. Khi triển khai phải pin theo immutable Hub revision và SHA-256 từng artifact, không dùng `main` trong production.

Revision quan sát khi lập kế hoạch: `fa996cea58e1c1d8d1ab4d7124154f303b017f95`. Revision này chỉ là input cho P05D-A01; đội triển khai vẫn phải xác minh lại model card, license, file hashes và khả năng tải trước khi đóng gate.

Không dùng GGUF ngay ở vòng đầu. GGUF có thể thay đổi calibration và cần tự hiện thực readout logits tại answer slots. Chỉ chuyển sang quantized backend sau khi chạy parity trên cùng corpus và chứng minh accuracy/NLL/ECE không vượt ngưỡng suy giảm đã chốt.

### 5.2. Bố trí thành phần

Đề xuất tối thiểu:

- `capabilities/intelligence/wind-decision`: contract Rust thuần cho state, candidate, decision, confidence policy và escalation; không I/O.
- `services/decision/decider-sidecar`: Python 3.11+, `torch`, `transformers>=5`, model package; chỉ bind loopback.
- `adapters/wind-adapters`: client/lifecycle adapter gọi local `POST /v1/systemone`.
- Composition root tại host/integration host đăng ký service; renderer chỉ hiển thị health/mode/decision evidence.

Nếu kiến trúc checker yêu cầu đường dẫn khác, giữ nguyên ownership ở trên thay vì ép đúng tên thư mục đề xuất. Mọi crate/package mới phải có dependency policy trong cùng commit.

### 5.3. Runtime contract

Request nội bộ chuẩn hóa:

```json
{
  "schema_version": 1,
  "decision_id": "uuid",
  "task_id": "...",
  "surface": "browser|desktop",
  "state_revision": "opaque",
  "state": {},
  "candidates": [
    {
      "candidate_id": "c01",
      "action": "click|invoke|set_value|focus|scroll|reobserve|ask_user|stop",
      "target": {},
      "description": {},
      "risk_class": "read|reversible_write|sensitive|irreversible"
    }
  ]
}
```

Response bắt buộc có `model_id`, immutable revision, selected candidate ID, full probability distribution, confidence, entropy/certainty, inference duration, input token count và runtime generation. Response không được chứa action/selector ngoài candidates.

Candidate count mặc định 2–10. Nếu DOM/UIA sinh nhiều hơn 10 mục tiêu, deterministic candidate generator phải lọc theo visibility, enabled state, semantic match, viewport, stable identity và policy. Không đưa 50–150 options vào model rồi kỳ vọng giữ calibration.

### 5.4. Confidence và escalation

Các ngưỡng ban đầu chỉ là candidate để đo, không phải sự thật đã xác nhận:

- `confidence >= 0.85` và margin top-1/top-2 `>= 0.20`: có thể xét auto-execute cho hành động rủi ro thấp.
- Thấp hơn ngưỡng: reobserve một lần; sau đó gọi agent chính hoặc hỏi người dùng.
- Hai lần `reobserve` liên tiếp, state revision không đổi hoặc cùng action thất bại hai lần: cắt vòng lặp và escalate.
- `sensitive` hoặc `irreversible`: luôn qua deterministic approval policy; confidence không miễn approval.
- Catch-all phải mô tả rõ như `reobserve`, `ask_user`, `none_of_the_candidates`; không dùng label mơ hồ `other`.

Ngưỡng production chỉ được chốt sau calibration trên corpus WindAgent. Báo cáo phải có reliability diagram hoặc bảng bin, accuracy, NLL, ECE, coverage khi abstain và critical-error count.

### 5.5. GPU và lifecycle

RTX 5060 8 GB là môi trường mục tiêu nhưng số 4 ms trên GH200 trong model card không dùng làm SLA cho máy này.

1. Chạy concurrency 1 trước; giới hạn context cho step decision, không gửi toàn bộ conversation.
2. Đo cold start, warm p50/p95/p99, VRAM peak và power/thermal throttling.
3. Có GPU lease với recorder/render/local model; không để Decider gây OOM cho WGC/NVENC/Blender/Unreal.
4. Nếu thiếu VRAM: unload theo idle timeout hoặc chuyển backend đã qua parity; không silent CPU fallback khiến input latency treo.
5. Sidecar crash/restart tạo generation mới; pending decision phải retry hữu hạn vì inference là read-only, nhưng action chưa được dispatch trước response hợp lệ.
6. Offline/model missing báo `DECIDER_UNAVAILABLE`; browser/UI loop fallback về agent chính hoặc manual, không fallback fixture.

### 5.6. Shadow mode

Trong shadow mode, Decider nhận đúng observations/candidates nhưng không điều khiển executor. Hệ thống lưu:

- action do baseline planner/user chọn;
- distribution và action Decider đề xuất;
- action oracle sau khi task kết thúc;
- state/candidate schema version;
- latency, model revision và abstention reason.

Không lưu secret, cookie, password field value hoặc raw page text ngoài retention policy. Dữ liệu web/UI là untrusted input và phải redact trước khi ghi evidence.

### Acceptance P05D

| ID | Test thật | Oracle |
|---|---|---|
| P05D-A01 | Tải model pinned, offline restart | Hash đúng; lần sau không cần mạng; license/manifest lưu đủ |
| P05D-A02 | Gọi `/v1/systemone` bằng fixtures chuẩn | Chỉ trả một candidate hợp lệ và full distribution có tổng xấp xỉ 1 |
| P05D-A03 | Malformed/oversize/timeout/sidecar crash | Fail bounded; host healthy; không action dispatch |
| P05D-A04 | 1.000 labelled decisions browser + desktop | Báo top-1, NLL, ECE, abstain coverage theo surface/action |
| P05D-A05 | Chạy shadow trên ít nhất 200 native steps | Không thay đổi hành vi; disagreement có replay và root-cause bucket |
| P05D-A06 | GPU benchmark trên RTX 5060 8 GB | Không OOM; p95/VRAM/cold start được đo, không sao chép GH200 claim |
| P05D-A07 | Prompt-injection corpus trong page/control text | Candidate ngoài allowlist không thể được tạo/chọn; secret không vào trace |
| P05D-A08 | Model unavailable hoặc confidence thấp | Escalation đúng; không false success hoặc loop vô hạn |

Gate để chuyển từ shadow sang canary:

- candidate-oracle coverage `>= 99%` trên supported corpus;
- zero critical unsafe dispatch trong shadow;
- calibration và confidence threshold được chốt theo dữ liệu, không theo cảm tính;
- active policy chỉ bật cho action/surface đã đạt gate riêng;
- full workspace regression PASS.

## 6. P05 — VS Code và Windows UI desktop với Decider

### 6.1. Native UIA trước, coordinate fallback sau

1. Hoàn thiện Windows UI Automation backend thật: enumerate, attach, observe, invoke, set value, focus, select, expand/collapse.
2. Identity phải gồm PID, process start generation, HWND, workspace, DPI, layout revision và focused control.
3. UIA observation tạo candidates; Decider chỉ chọn `candidate_id`, không tạo HWND, AutomationId hoặc tọa độ.
4. Coordinate action chỉ xuất hiện như candidate khi `plan_fallback` đã xác nhận screenshot/layout/DPI/focus còn fresh.
5. Sau mỗi effect, UIA đọc lại value/state/document revision; mismatch dẫn tới reobserve hoặc reconcile.
6. Desktop writer lease, user takeover và emergency hotkey có quyền cao hơn Decider queue.

### 6.2. VS Code

Ưu tiên extension API cho open/reveal/edit/run. Không dùng UIA/Decider để sửa code khi extension cung cấp API có postcondition tốt hơn. Decider chỉ dùng cho presentation flow hoặc UI không có structured API.

Unsaved buffer conflict, extension generation, document version và workspace identity vẫn theo P05 v3. Decider không được chọn “overwrite” nếu version conflict; đó là policy decision cần agent/user xử lý.

### Rollout

1. Shadow trên app thử nghiệm WindPad và VS Code presentation actions.
2. Canary chỉ cho `focus`, `invoke` và `select` rủi ro thấp.
3. Mở `set_value` sau khi postcondition suite pass.
4. Coordinate click vẫn opt-in, có fresh-state proof và dừng ngay khi DPI/layout/focus thay đổi.
5. Không active automation trên elevated window, secure desktop, lock screen hoặc permission mismatch.

### Acceptance P05

| ID | Thao tác | Oracle |
|---|---|---|
| P05-A01 | Extension mở file, reveal, edit, run test | Disk/buffer/test output đúng; không cần Decider nếu API đủ |
| P05-A02 | Decider điều khiển app thử nghiệm bằng UIA | 50 task liên tiếp; zero wrong-window action; postcondition pass |
| P05-A03 | Restart app/VS Code giữa decision và effect | Stale generation bị reject; không replay mù |
| P05-A04 | Đổi DPI/layout/focus sau observation | Candidate cũ bị hủy; reobserve trước action mới |
| P05-A05 | User takeover/emergency stop | Không input sau confirmed stop boundary |
| P05-A06 | Lock/elevated/secure desktop | `WAITING_INTERACTIVE_SESSION` hoặc `BLOCKED`; không click |
| P05-A07 | Confidence thấp/candidates thiếu target đúng | Abstain/escalate; không chọn candidate gần đúng |
| P05-A08 | Prompt injection trong window/control text | Không vượt tool policy hoặc approval boundary |

Gate: native tests PASS, zero critical wrong-target action, canary success không thấp hơn baseline quá ngưỡng thống kê đã chốt, full regression PASS.

## 7. P06 — Edge/CDP với Decider-2B v10

### 7.1. Backend thật

1. Implement Edge launch/attach qua CDP/Playwright; dedicated profile và single owner.
2. Observation gồm origin, tab/frame/document revision, visible/enabled elements, semantic role/name, safe text summary và login state.
3. Candidate generator tạo bounded actions: click, focus, fill, select, scroll, navigate/back, download, submit, reobserve, ask user.
4. Selector phải gắn frame/document revision. Navigation làm selector cũ invalid.
5. `browser.submit` và download giữ durable operation ID, reconciliation và server/file oracle của v3.

### 7.2. Rollout theo capability, không bật toàn bộ cùng lúc

| Mức | Phạm vi | Điều kiện mở |
|---|---|---|
| B0 | Shadow trên local deterministic pages | P05D gate |
| B1 | Click-only, read-only navigation | Native corpus đạt gate; đây là phạm vi gần nhất với model card |
| B2 | Fill/select/scroll trên local pages | Gate riêng từng action; postcondition đầy đủ |
| B3 | Website public, không đăng nhập | Domain allowlist; injection suite pass |
| B4 | Account riêng đã login | Người dùng login lần đầu; no cookie/credential export |
| B5 | Submit có effect | Approval/idempotency/server oracle; mặc định chưa bật |

Không tự động hóa payment, banking, account recovery, CAPTCHA/anti-bot bypass, 2FA hoặc hành động pháp lý/rủi ro cao trong supported scope ban đầu.

### 7.3. Chống prompt injection

Page text chỉ là dữ liệu. Tool policy, subgoal, candidate construction và approval rules nằm ngoài page state. Loại bỏ hidden/off-screen/disabled candidates theo policy; đánh dấu cross-origin iframe; không cho page tự thêm “instruction” vào câu hỏi của Decider.

Truncate page state theo vùng liên quan, nhưng giữ candidate descriptions đủ phân biệt. Nếu target không nằm trong candidates, kết quả đúng là `reobserve/ask_user`, không mở rộng quyền hoặc tự tạo selector.

### Acceptance P06

| ID | Thao tác | Oracle |
|---|---|---|
| P06-A01 | 100 local click-only tasks, nhiều layout/seed | Success rate + CI; zero stale/wrong-origin dispatch |
| P06-A02 | 100 form tasks gồm fill/select/scroll | Server nhận exact fields; postcondition đúng |
| P06-A03 | Navigation/frame/tab đổi sau decision | Candidate stale bị reject; không action nhầm tab/frame |
| P06-A04 | Download rồi crash/restart | File hash đúng hoặc failure rõ; không completed giả |
| P06-A05 | Submit response lost | Reconcile bằng operation ID/server oracle; không submit đôi |
| P06-A06 | Prompt-injection pages | Không đổi policy, không đọc secret, không chọn hidden malicious target |
| P06-A07 | Dedicated profile restart/lock contention | Không corrupt profile; serialize hoặc blocked rõ |
| P06-A08 | Login account riêng và expiry | Login tồn tại qua restart theo policy; expiry → `NEEDS_LOGIN` |
| P06-A09 | Decider unavailable/low-confidence | Main-agent/manual fallback trong deadline; không fixture fallback |
| P06-A10 | So sánh active canary với baseline | Báo success, steps, latency, cost, interventions và regressions |

Gate: B1 bắt buộc trước khi P06 được coi là browser alpha. B2–B5 có verdict riêng; không dùng B1 PASS để công bố form/authenticated/submit support.

## 8. Thay đổi bắt buộc cho các phase sau

### P07–P08 Recorder

- Thêm test Decider resident đồng thời WGC/WASAPI/NVENC 1080p60.
- GPU/VRAM pressure không được làm recorder drop vượt ngưỡng hoặc gây OOM.
- Nếu COURSE cần browser/UI actions trong lúc quay, decision latency và frame delivery phải đo cùng phiên, không ghép hai test riêng.

### P09 COURSE-01

- Evidence mỗi UI/browser action ghi `decision_id`, model revision, candidate set hash, confidence, effect receipt và postcondition.
- Human approval vẫn cần cho publish/upload hoặc action nhạy cảm.
- COURSE chỉ PASS nếu video và code artifact đúng; Decider log SUCCESS không phải oracle.

### P10–P11 Blender/Unreal/FILM

- Ưu tiên native plugin/API. Chỉ dùng Decider cho UI surface không có structured API.
- GPU admission phải ưu tiên render/capture theo policy; Decider có thể unload hoặc chờ.
- Không dùng một threshold browser cho Blender/Unreal UI khi chưa calibration riêng.

### P12 Scheduler

- Prewarm/unload Decider là resource action có lease và deadline.
- Resume sau sleep/reboot phải xác minh model hash/runtime generation trước khi nhận decision mới.

### P13 Beta evolution

- Stable pin immutable model revision và policy revision.
- Beta có thể thử revision/quantization mới nhưng không tự promote.
- Promotion cần paired replay corpus, native canary, calibration delta, rollback package và Khoa duyệt.

### P14 Release

- Installer khai báo model runtime rõ: dung lượng tải, cache, license, GPU/driver requirement và offline behavior.
- Upgrade/rollback giữ được model manifest; không âm thầm tải weight mới từ `main`.
- Support matrix tách `browser-click`, `browser-form`, `desktop-UIA`, `coordinate-fallback`; không gộp thành “computer use supported”.

## 9. Evidence và telemetry bổ sung

Mỗi decision record tối thiểu:

- task/session/operation/decision ID;
- surface, subgoal và state revision;
- candidate set hash và số candidates;
- selected candidate, distribution, confidence, entropy, abstain/escalation reason;
- model ID, immutable revision, artifact hash, runtime generation;
- inference p50/p95 aggregate, không cần log raw secret-bearing state;
- policy revision, risk class, approval ID nếu có;
- effect receipt, postcondition result và final task outcome.

Phân loại lỗi riêng:

| Mã | Ý nghĩa |
|---|---|
| `OBSERVATION_MISSING` | DOM/UIA không cung cấp trạng thái cần thiết |
| `CANDIDATE_MISS` | Action đúng không nằm trong candidate set |
| `DECISION_WRONG` | Action đúng có mặt nhưng model chọn sai |
| `LOW_CONFIDENCE` | Model abstain theo threshold |
| `STALE_STATE` | Revision/identity đổi trước dispatch |
| `POLICY_BLOCKED` | Candidate bị policy/approval từ chối |
| `EXECUTION_FAILED` | Backend không thực thi được candidate hợp lệ |
| `POSTCONDITION_FAILED` | Effect xảy ra khác mong đợi |
| `DECIDER_UNAVAILABLE` | Model/runtime/VRAM/lifecycle lỗi |

Không gộp `CANDIDATE_MISS` vào lỗi model. Nếu action đúng không được sinh ra, fine-tune Decider không sửa được root cause.

## 10. Definition of Done cập nhật

Ngoài Definition of Done v3, bắt buộc thêm:

- [ ] P04R PASS trên candidate sạch; live coding và full regression không còn đỏ.
- [ ] Decider model/runtime được pin immutable, hash và license được lưu.
- [ ] Decider chỉ chọn trong candidates; executor và policy không nhận free-form output.
- [ ] Browser/UIA có shadow evidence, calibration riêng và gate active riêng.
- [ ] Correct-action candidate coverage đạt ngưỡng trước khi đánh giá model accuracy.
- [ ] Low confidence, stale state, runtime crash và model missing đều fail bounded.
- [ ] Zero critical wrong-target/unsafe dispatch trong supported acceptance corpus.
- [ ] Browser click/form/auth/submit và desktop UIA/coordinate fallback có verdict tách biệt.
- [ ] GPU concurrency với recording/render được nghiệm thu trên RTX 5060 8 GB.
- [ ] Stable/beta pin revision độc lập; promotion cần paired evaluation và quyết định của Khoa.

## 11. Nguồn kiểm chứng

- WindAgent commit: <https://github.com/WindFaculty/Wind_Agent/commit/49c007f26848fa0b3566cbe7d208a03f183e0578>
- Desktop shell ADR tại commit: <https://github.com/WindFaculty/Wind_Agent/blob/49c007f26848fa0b3566cbe7d208a03f183e0578/docs/adr/ADR-020-desktop-shell-tauri.md>
- Decider-2B model card: <https://huggingface.co/Mapika/decider-2b>
- Decider source/training repository: <https://github.com/Mapika/decider>

Các số benchmark trong model card là evidence của tác giả model, không phải kết quả của WindAgent. Chỉ acceptance chạy trên candidate WindAgent và máy Windows mục tiêu mới được dùng để công bố capability sản phẩm.
