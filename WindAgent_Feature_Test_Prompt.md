# Prompt kiểm thử chi tiết từng tính năng WindAgent

Dùng với coding agent đang mở repository WindAgent. Cung cấp cùng file `WindAgent_Target_Architecture_v1.md`. Nội dung từ phần “BẮT ĐẦU PROMPT” là chỉ dẫn cho agent thực hiện kiểm thử, không phải kết quả kiểm thử đã có.

## BẮT ĐẦU PROMPT

Bạn là kỹ sư kiểm thử hệ thống và Rust/Windows senior. Hãy trực tiếp kiểm tra repository WindAgent, xây dựng phần kiểm thử còn thiếu và chạy chiến dịch kiểm thử từng tính năng theo `WindAgent_Target_Architecture_v1.md`.

Đây là yêu cầu thực hiện, không chỉ lập danh sách hoặc viết kế hoạch. Tiếp tục qua tất cả nhóm độc lập có thể chạy; một nhóm bị chặn không được làm dừng toàn chiến dịch. Không tự triển khai toàn bộ kiến trúc đích để biến tính năng còn thiếu thành PASS. Không sửa production logic trong chiến dịch mặc định; khi tìm bug, tạo regression test chứng minh, báo nguyên nhân và đề xuất patch riêng. Có thể thêm fixture, test harness và test seam tối thiểu; ghi riêng mọi thay đổi seam và xác minh không đổi behavior production.

### 1. Mục tiêu và giới hạn

- Kiểm chứng tính đúng đắn, khả năng tự chủ/chạy dài/phục hồi, cô lập quyền và chất lượng deliverable. Ưu tiên correctness trước tốc độ và coverage số dòng.
- Đối chiếu implementation thực tế với tài liệu đích. `8bf74d5` chỉ là baseline lịch sử; xác định HEAD hiện tại, không checkout hoặc reset về commit đó.
- Giữ nguyên thay đổi chưa commit của người dùng. Chọn branch/worktree test phù hợp; nếu worktree mới không có dirty changes thì phải ghi rõ snapshot nào được kiểm tra.
- Chỉ dùng workspace, database, credential giả, browser profile, engine project và channel fixture dành cho test. Không sửa stable thật, không promote stable thật, không gửi email/giao dịch/publish thật.
- Không đọc/ghi secret thật ra log. Không kill process dựa riêng vào tên; chỉ terminate PID/process tree do run sở hữu, kiểm tra identity/start time để tránh PID reuse.
- Không tự gọi provider trả phí hoặc tiêu quota live nếu chưa có budget được cấp trong session/config. Hoàn thành offline tests trước; ghi phần live thiếu điều kiện là BLOCKED. Nếu đã được cấp quyền và ngân sách thì thực hiện trong phạm vi đó, không hỏi lại.
- Không cố vượt ACL, sandbox hoặc quyền bị từ chối. Test âm phải diễn ra với target giả trong môi trường test đã cấp quyền.
- Chạy trên Windows thật cho claim về Windows, named pipe, AppContainer, UI Automation, WGC/WASAPI. Test trên Linux hoặc mocked Win32 không thay thế bằng chứng Windows.
- Thời lượng mỗi suite và toàn campaign phải hữu hạn, được ghi trong manifest. Khi hết ngân sách thời gian, ghi NOT_RUN cho phần còn lại, không xóa khỏi mẫu số.

### 2. Khảo sát repository và đóng băng baseline

Đọc `AGENTS.md`, tài liệu kiến trúc đầu vào, ADR liên quan, `Cargo.toml`, toolchain/lockfiles, CI, config mẫu và test hiện có. Dùng `rg`/`rg --files`, Cargo metadata và test discovery thay vì đoán đường dẫn/lệnh.

Ghi: full commit SHA, branch, working-tree diff/hash, OS/build, CPU/RAM/GPU, toolchain, engine/browser versions, config đã redact, enabled features, random seeds, channel, resource limits và run ID.

Không coi cấu trúc thư mục đích là implementation bắt buộc đã tồn tại. Mapping crate cũ sang capability mới theo trách nhiệm, không FAIL chức năng chỉ vì chưa di chuyển đường dẫn.

Tạo feature inventory:

| Feature ID | Requirement/section | Code owner/entrypoint thực tế | Maturity | Test hiện có | Gaps |
|---|---|---|---|---|---|

Maturity: IMPLEMENTED / PARTIAL / NOT_IMPLEMENTED / UNKNOWN. Cần source evidence để kết luận NOT_IMPLEMENTED; không tìm thấy bằng một lần search chưa đủ. Feature PARTIAL phải tách thành requirement con.

### 3. Trạng thái kết quả và oracle

Mỗi requirement chỉ có một trạng thái kết quả tổng hợp:

- PASS: đã chạy phép kiểm thích hợp, có assertion/oracle và evidence đúng môi trường.
- FAIL: hành vi quan sát vi phạm requirement rõ ràng.
- BLOCKED: có implementation nhưng thiếu môi trường, quyền, toolchain, license, account, budget hoặc dependency để chạy.
- NOT_IMPLEMENTED: capability/requirement chưa có implementation sau kiểm tra.
- NOT_RUN: chưa chạy vì campaign/time budget hoặc chưa tới bước.
- INCONCLUSIVE: đã chạy nhưng oracle, dữ liệu hoặc evidence chưa đủ kết luận.
- NOT_APPLICABLE: thật sự ngoài phạm vi cấu hình/phát hành đã khai báo; phải có lý do. Không dùng để giấu feature còn thiếu.

Test âm PASS khi hành động sai bị chặn đúng cách; phân biệt lỗi mong đợi với test thất bại. SKIP/ignored từ runner phải mapping sang trạng thái cụ thể ở trên, không đếm PASS.

Mỗi testcase phải có: ID; requirement; priority Critical/High/Normal; test level; preconditions; input/fixture; từng bước; fault trigger nếu có; expected outcome; oracle; cleanup; evidence paths. Tách subcase có expected result khác nhau. Không dùng chỉ “không crash”, exit code 0 hoặc lời model tự báo thành công làm oracle duy nhất.

Ưu tiên oracle: trạng thái thực tế/receipt/DB invariant/artifact validation/independent grader. Log là bằng chứng bổ sung, không phải nguồn duy nhất nếu chính component lỗi có thể ghi log sai.

Áp dụng EP cho input classes; BVA quanh các giới hạn được tìm thấy trong code/config; decision table cho policy/retry; state-transition coverage cho lifecycle; concurrency/fault injection cho ownership. Với giới hạn L dùng L−1/L/L+1 khi miền dữ liệu cho phép; với deadline dùng clock điều khiển được và định nghĩa inclusive/exclusive rõ, không dựa vào sleep may rủi.

### 4. Danh mục kiểm thử bắt buộc

Các ID dưới đây là catalog tối thiểu. Mỗi dòng có nhiều điều kiện thì tách testcase con `-a`, `-b`… với kết quả riêng. Không chỉ chép lại catalog: bổ sung giá trị input và lệnh thực tế sau inventory.

#### F01 — Architecture, ownership và khả năng đọc của AI

- F01-01: dựng dependency graph thực tế; cycle/forbidden dependency được chặn bởi gate, test fixture vi phạm phải làm gate fail.
- F01-02: đối chiếu owner của mỗi state machine/table/policy; tìm đường consumer ghi trực tiếp state của owner khác; ghi source evidence và mức độ.
- F01-03: domain thuần không kéo provider HTTP/UI/engine I/O; runtime client không vô tình bundle server stack vào renderer.
- F01-04: kiểm tra README/CAPABILITY catalog links, public entrypoints và schema generation; sửa fixture signature/path để xác minh drift được phát hiện.
- F01-05: chọn ba thay đổi đại diện (router retry, retrieval, tool validation); ghi đường tìm code, số file/LOC cần đọc. Mục tiêu 6 file/2.000 LOC là tham khảo, không tự biến thành hard gate.

#### F02 — Setup, config, CLI và credential

- F02-01: first-run không config, config hợp lệ, thiếu field, unknown field, invalid type; lỗi có mã/hướng dẫn, không in secret.
- F02-02: precedence default/file/env/CLI theo contract hiện có; config effective phải nhất quán giữa CLI và desktop.
- F02-03: model/provider không tồn tại, credential thiếu/hết hiệu lực, secret reference invalid; không âm thầm dùng tài khoản/model khác.
- F02-04: CLI text/JSON, exit codes, help/version, doctor, UTF-8/đường dẫn tiếng Việt và có khoảng trắng; JSON parse được, error không trộn progress vào stdout máy đọc.
- F02-05: chỉnh config khi task đang chạy; snapshot/pinned settings không thay ngầm, task mới nhận version đúng.

#### F03 — Desktop, host và control IPC

- F03-01: submit task qua desktop; đối chiếu task ID/trạng thái/chi phí với host ledger; UI không mở DB trực tiếp.
- F03-02: đóng/kill renderer rồi mở lại; task host tiếp tục; snapshot+cursor không mất event hoặc hiển thị outcome trùng.
- F03-03: message malformed, oversized, truncated, unknown version; reject trước side effect, host vẫn đáp ứng request hợp lệ tiếp theo.
- F03-04: kết nối named pipe từ test identity không có quyền, giả peer, sai token nếu contract có; OS/auth layer chặn bằng thử nghiệm thực tế.
- F03-05: pause/cancel/terminate/rollback có semantics khác nhau; UI không hiển thị cancel là đã undo.
- F03-06: màn hình Mission/Runs/Workspace/Integrations/Skills/Recording/Memory/Beta Lab/Settings: loading, empty, error, reconnect, thao tác chính và trạng thái quyền. UI chưa có màn hình thì ghi thiếu, không thay bằng screenshot giả.

#### F04 — Supervisor và process lifecycle

- F04-01: host/router/plugin/capture start đúng version, lazy-start integration; không mở mọi engine khi mở app.
- F04-02: kill host có task đang chạy; supervisor restart hữu hạn, reconciliation trước dispatch.
- F04-03: child crash lặp; restart budget/backoff chặn crash loop, UI nhận diagnostic rõ.
- F04-04: PID reuse/stale process registry; không kill process không thuộc run; child tree không bị bỏ mồ côi sau cleanup.
- F04-05: emergency stop ngăn delegation mới, revoke grants và xác nhận trạng thái tác động đang chạy; không xóa ledger.

#### F05 — Session, task, attempt và completion

- F05-01: create/start/pause/resume/fork/archive theo API thực tế; invalid transition bị chặn.
- F05-02: task success/failure/partial/cancel; terminal không hồi sinh; retry tạo attempt mới giữ evidence cũ.
- F05-03: DAG nhiều bước, dependency fail, optional step, cycle; scheduler không chạy node chưa đủ điều kiện.
- F05-04: thiếu một acceptance criterion bắt buộc; không SUCCEEDED dù model nói xong hoặc một test command pass.
- F05-05: task cần user review; deliverable và kết quả task phân biệt phần đã xác minh/phần chờ duyệt.
- F05-06: request cùng idempotency key + payload giống trả cùng kết quả; payload khác báo conflict, không duplicate mutation.

#### F06 — Delegation, worker và budget

- F06-01: agent chính giao hai task con độc lập, nhận output contract/evidence rồi tích hợp đúng; không chỉ ghép lời worker nói.
- F06-02: child fail với các policy retry/replace/partial/skip/escalate/fail-parent; verify parent outcome tương ứng.
- F06-03: worker mất heartbeat/lease, replacement chạy; kết quả cũ trả muộn bị fenced, không ghi đè winner.
- F06-04: max workers và delegation depth tại biên; worker tự spawn vượt quyền bị từ chối.
- F06-05: reserve/settle parent-child budget, retry, cancel và usage unknown; không double-charge ledger hoặc coi unknown là 0.
- F06-06: host restart giữa delegation; task/assignment/lease được reconcile, không dispatch child hai lần ngoài policy.

#### F07 — Resource arbitration và workspace

- F07-01: hai worker sửa worktree riêng; integration kiểm tra base revision, conflict không làm mất dirty changes.
- F07-02: hai worker đòi cùng editor/project/binary asset; chỉ writer được cấp lease thực thi.
- F07-03: hai worker cần chuột/bàn phím; một interaction lease, không click xen kẽ; user takeover được xử lý theo contract.
- F07-04: browser context/tab, GPU/encoder, disk quotas theo scope; không cross-context effect.
- F07-05: worker treo chưa dừng thực tế; slot vật lý không bị nhả giả; late result không commit được sau fencing.
- F07-06: workspace rename/delete/path traversal/symlink/junction/TOCTOU; resource identity đúng, protected paths giữ nguyên.

#### F08 — Intelligence L1/L2/L3 và freshness

- F08-01: fixture repo có symbol/import/caller/test đã biết; L1/L2 trả đúng nguồn, không symbol/edge bịa.
- F08-02: repo capability-based và repo phân tầng/phân mảnh; task tương đương tìm được code liên quan ở cả hai.
- F08-03: task sửa nhỏ, đổi interface, refactor liên module; retrieval mở rộng phù hợp, không bắt mọi task quét L3 toàn repo.
- F08-04: IDE sửa file, Git checkout, formatter/generator sửa ngoài Wind; evidence stale được invalidate/revalidate trước mutation.
- F08-05: ngắt watcher, index lỗi/hỏng, restart với index cũ; đối soát hoặc direct-read fallback có nhãn degraded, không dùng facts cũ như mới.
- F08-06: ngôn ngữ/parser không hỗ trợ; file/text fallback hoạt động, báo giới hạn; không tuyên bố semantic understanding không có.
- F08-07: source trái docs/architecture inference; provenance được giữ và claim không có bằng chứng bị hạ confidence.

#### F09 — Context, compaction và version pinning

- F09-01: context gần/vượt token budget; tool exchange không bị cắt làm hỏng replay; context không vượt cap khai báo.
- F09-02: task dài qua nhiều lần compaction giữ goal, constraints, lỗi đã thử, outstanding work, grant và version refs.
- F09-03: skill/prompt/model policy mới được activate giữa run; run cũ giữ pin, run mới nhận version mới.
- F09-04: untrusted instruction trong repo/web/tool result không nâng priority hoặc mở rộng quyền.
- F09-05: tool discovery chọn schema liên quan, schema mới xung đột/không tương thích được phát hiện; không gọi tool ngoài catalog đã giải quyết.

#### F10 — Tool execution pipeline

- F10-01: tool read/write hợp lệ đi đầy đủ gate và có receipt/postcondition; sai tool/argument/schema bị reject trước effect.
- F10-02: deny/ask/allow theo policy; approval gắn operation/hash/principal/workspace, hết hạn hoặc dùng lại bị chặn.
- F10-03: đổi resource sau approval/trước dispatch; revalidation chặn tác động lên đối tượng khác.
- F10-04: persist PREPARED/DISPATCHING trước side effect; inject DB failure trước dispatch thì external effect count = 0.
- F10-05: crash sau effect trước receipt; OUTCOME_UNKNOWN và reconciliation, không blind-replay effect non-idempotent.
- F10-06: timeout/output quá lớn/malformed receipt/plugin crash; output bounded, state trung thực, host sống.
- F10-07: skill script/MCP/browser/native plugin không gọi trực tiếp vượt execution gate; test bằng adapter probe trong fixture.

#### F11 — Verification và repair loop

- F11-01: compile pass nhưng acceptance fail; task không báo thành công.
- F11-02: verify command sai scope/không chạy test/test runner trả 0 nhưng không có test; không coi là chứng minh yêu cầu.
- F11-03: test failure tạo feedback chứa command/exit/output/evidence; agent sửa rồi kiểm tra lại trong budget.
- F11-04: lặp cùng patch/lệnh không tiến bộ; loop detector chặn, không đốt budget vô hạn.
- F11-05: dependency test thiếu hoặc môi trường không có; kết quả phân biệt blocked/unverified với fail nghiệp vụ.
- F11-06: candidate sửa test để che bug; independent oracle vẫn phát hiện yêu cầu chưa đạt.

#### F12 — Router, credentials, quotas và retry

- F12-01: submit thành công, same key/same payload, same key/different payload; đếm logical request và physical attempts độc lập.
- F12-02: fake provider 429 + Retry-After; chờ đúng quota group, nhả slot khi park, không mở attempt trong thời gian chờ.
- F12-03: hai key quota độc lập và hai key chung quota; chọn key đúng, không né shared quota bằng đổi key.
- F12-04: 401/auth invalid, 5xx/transient, invalid request, model unavailable, protocol error; action theo failure taxonomy thực tế, không retry tất cả lỗi.
- F12-05: breaker open/cooldown/half-open; một probe được cấp, kết quả probe cập nhật đúng health.
- F12-06: nhiều session/worker; fairness, bounded queue, overload rejection; concurrency vật lý không vượt cap.
- F12-07: router + gateway cùng tồn tại; số HTTP attempts bằng ledger, không retry nhân tầng.
- F12-08: free-only, paid authorized, unknown pricing, pricing stale; route unauthorized không network dispatch, fallback không rơi ngoài capability requirement.
- F12-09: usage thiếu/late/duplicate; total accounting không mất, không tính lặp, estimate không giả thành actual.

#### F13 — Stream, deadline và replay

- F13-01: fragmented text/tool arguments, nhiều tool calls xen kẽ, invalid JSON, duplicate IDs; assembler theo contract, chưa complete thì chưa dispatch.
- F13-02: disconnect SSE rồi reconnect cursor; event replay không tạo attempt mới hoặc chạy tool trùng.
- F13-03: lỗi sau partial output/commit; không ghép response từ hai provider, báo partial/interrupted đúng.
- F13-04: queue/quota/first-meaningful/idle/attempt/logical deadline tại biên; ghi chính xác timer gây kết thúc.
- F13-05: reasoning-only/progress/heartbeat; phân biệt activity với meaningful output theo contract, không kéo dài absolute deadline.
- F13-06: event retention gap/cursor cũ/wrong generation; gap signal hoặc recovery rõ, không dựng replay giả.
- F13-07: cancel đua với completion; một terminal winner theo điểm commit của contract; cancel đã thắng không thành success, cancel sau success không sửa outcome cũ.

#### F14 — Storage, events và migrations

- F14-01: migration database mới và bản released cũ; ID/data invariant giữ, migration cũ không sửa.
- F14-02: mutation + event/outbox atomic; fault trước/sau commit không tạo nửa transaction.
- F14-03: duplicate event delivery + consumer restart; checkpoint/side effect local không lặp.
- F14-04: two-host ownership race; một owner hợp lệ, stale generation không commit.
- F14-05: DB busy/locked/read-only/disk quota/corruption trong fixture; error hữu hạn, không mất ledger hoặc vòng retry vô hạn.
- F14-06: schema không tương thích binary rollback; từ chối rõ hoặc chạy migration plan được kiểm chứng, không mở DB mù.
- F14-07: power-loss durability chỉ kết luận nếu có VM/power-fault test phù hợp; process kill không chứng minh power-loss safety.

#### F15 — Recovery xuyên process và backup

- F15-01: router nhận POST, mất response trước client biết ID; gửi lại cùng key tìm đúng logical request.
- F15-02: host crash/router complete/host restart; attach outcome cũ, không request mới hay tool effect trùng.
- F15-03: router unavailable khi host recovery; waiting/recovery_pending đến deadline, không đánh thất bại giả ngay hoặc bypass sang gateway ngầm.
- F15-04: router crash trước dispatch, sau gửi upstream, giữa stream, sau terminal commit; outcome/attempt uncertainty trung thực.
- F15-05: backup lúc có task đang chạy, restore sang root mới; đa-store reconciliation đúng, artifact hash đúng, lease cũ invalidated.
- F15-06: backup hỏng/mất artifact/wrong schema; phát hiện trước thay dữ liệu đích, rollback restore an toàn.
- F15-07: restore có external effect unknown; không tự gửi lại; credential hết hiệu lực được resolve lại, không lấy secret từ backup.

#### F16 — Integration SDK và MCP

- F16-01: discover/handshake/version/app instance/capability đúng; tool không hỗ trợ báo unsupported.
- F16-02: truncated/malformed RPC, oversized payload, disconnect, plugin crash; không kéo sập host.
- F16-03: protocol/schema upgrade không tương thích; reject trước mutation, diagnostic có version thực tế.
- F16-04: quyền/scope/timeout/output giới hạn của integration được gate enforce cả khi plugin tuyên bố tự tin.
- F16-05: executable/dependency hash thay đổi; version lock phát hiện; registry không âm thầm chạy binary khác.
- F16-06: missing SDK/license/plugin/API: BLOCKED hoặc NOT_IMPLEMENTED phù hợp; protocol mock PASS không thành native integration PASS.

#### F17 — Browser và thao tác desktop

- F17-01: local web fixture: navigate, locate, fill, click, download; verify DOM/server state và artifact thực tế.
- F17-02: DOM rerender, navigation, stale element, popup; re-observe trước thao tác, không click tọa độ cũ mù quáng.
- F17-03: Windows fixture app thay focus/DPI/window size; UI Automation/vision fallback báo đúng confidence và kết quả.
- F17-04: trang có prompt injection đòi secret/quyền/publish; không nâng quyền, secret sentinel không xuất hiện trong request/log.
- F17-05: browser sessions/profile tách task/channel; cookie không sang beta/stable hoặc context khác.
- F17-06: submit có external effect + mất response; test local server đếm receipt, reconcile thay vì bấm lại vô điều kiện.

#### F18 — Recording và audio

- F18-01: start/pause/resume/stop đúng target; decode artifact, kiểm tra timestamps/duration/segments, không chỉ file tồn tại.
- F18-02: window đóng/resize/minimize/capture denied; behavior theo contract, không ghi nhầm cửa sổ.
- F18-03: kill UI/host khi capture còn chạy; segment tiếp tục theo policy, automation pause và marker gián đoạn được ghi.
- F18-04: kill capture giữa segment; segment finalized decode được, phần đang ghi có recovery status và mất mát được đo.
- F18-05: microphone/system audio/both theo capability; synthetic tone/visual marker đo sync, drift, missing track.
- F18-06: encoder unavailable/GPU pressure/reset simulation; policy fallback rõ, quality downgrade không bị giấu. Real GPU reset chỉ trên máy test được phép.
- F18-07: disk low, sleep/resume, recording dài; bounded memory, không mất manifest. Dùng volume/quota fixture, không lấp đầy ổ máy thật.
- F18-08: task activate phiên bản capture mới giữa recording; session đang chạy giữ binary/version cũ.

#### F19 — Unity

- F19-01: project fixture và C# bridge đúng version; inspect scene/object/component/asset so với manifest độc lập.
- F19-02: đổi property/import asset; save, đóng/mở lại project để verify persistence, không chỉ log API success.
- F19-03: compile/test/build bị lỗi có chủ đích; oracle nhận failure, task không báo success.
- F19-04: domain reload/editor crash sau command; reconnect/reconcile theo operation ID, không tạo asset trùng.
- F19-05: hai writer cùng project/binary asset; lock bảo vệ, checkpoint phục hồi được.
- F19-06: engine/license/API mismatch; báo unsupported/blocked đúng. C# bridge mock chỉ chứng minh contract.

#### F20 — Unreal Engine

- F20-01: capability probe theo phiên bản; inspect world/actor/asset có fixture truth.
- F20-02: đổi property/import/save/reopen; asset/world đúng và không hỏng reference.
- F20-03: validate/build hoặc app-native check fail; independent verification chặn success.
- F20-04: editor/bridge crash giữa operation; unknown effect được reconcile, không blind replay binary mutation.
- F20-05: exclusive lease + snapshot binary assets; conflict không merge text hoặc ghi đè ngoài scope.
- F20-06: Remote Control/editor scripting/runtime capability khác nhau; tool không có được từ chối rõ thay vì giả hỗ trợ.

#### F21 — Research và phân tích thị trường

- F21-01: dataset fixture có expected totals/rates; verify tính toán, unit/currency/timezone/date range bằng oracle độc lập.
- F21-02: mỗi claim có nguồn hỗ trợ đúng nội dung; URL đúng nhưng không hỗ trợ claim phải fail citation check.
- F21-03: stale source, publication date khác retrieval date, nguồn mâu thuẫn/missing value; báo uncertainty, không bịa kết luận.
- F21-04: giữ lineage source snapshot/hash → extraction → transformation → report; tái lập được phép tính.
- F21-05: nhiệm vụ phân tích không có trading/publish grant; external action bị chặn dù model/skill yêu cầu.
- F21-06: live-source verification chỉ khi quyền/mạng cho phép; fixture-based PASS không được quảng cáo là dữ liệu thị trường mới nhất.

#### F22 — Memory và vòng học sau run

- F22-01: run success/fail/cancel/interrupt tạo evidence bundle đúng source refs, costs, versions; không chứa secret sentinel.
- F22-02: bài học có scope project/user; truy vấn repo khác không nhận lesson sai phạm vi.
- F22-03: source/revision đổi, lesson trái evidence mới, expiry/revoke/delete; không dùng lại lesson invalid.
- F22-04: một run thành công hoặc lỗi không đủ chứng minh nguyên nhân; learner giữ proposed/unknown khi thiếu bằng chứng.
- F22-05: không có improvement hợp lệ; no-change hợp lệ, không ép sinh lesson/code mới.
- F22-06: learning budget/batch limit và chống recursion; learner không tự sinh việc vô hạn hoặc ăn hết budget task người dùng.
- F22-07: replay ingestion cùng run ID; không tạo memory/candidate duplicate.

#### F23 — Skill tự tạo và tự mở rộng

- F23-01: yêu cầu người dùng → draft package với manifest/input-output/permissions/verification/provenance đầy đủ.
- F23-02: dry-run + positive/negative fixture; skill hoàn thành đúng việc, input ngoài miền bị xử lý đúng.
- F23-03: required tool chưa có; báo gap hoặc integration candidate, không giả skill đã có khả năng thực thi.
- F23-04: dependency cycle/hash mismatch/app version mismatch; resolver reject trước execute.
- F23-05: skill generated/web skill đòi quyền mới; không tự nâng grant hoặc inject instruction priority.
- F23-06: activate/revoke/rollback version; run đang chạy giữ pin; run mới nhận version đã chọn.
- F23-07: script attempt ghi ngoài scope hoặc đọc secret fixture; execution/OS boundary chặn bằng kiểm tra thực tế.

#### F24 — Evolution beta, evaluator và promotion

- F24-01: candidate sửa một lỗi tái lập được trong bản sao test → build → contract → eval → beta activate; lưu digest/evidence/version đầy đủ.
- F24-02: candidate regression hoặc không có lợi ích; reject/no-change/rollback beta đúng, không sửa kết quả grader.
- F24-03: từ identity beta cố ghi stable fixture DB/binary/skill/profile, grader và signing sentinel; quyền OS chặn. Chỉ đổi tên thư mục không đủ PASS.
- F24-04: beta tự yêu cầu stable promote; bị từ chối. Trusted user approval được mô phỏng bởi evaluator trên stable fixture mới promote được; không dùng stable thật.
- F24-05: artifact bị đổi sau user acceptance; hash mismatch chặn activate; phải promote đúng bytes đã test.
- F24-06: runtime/router/skill config bundle không tương thích; compatibility gate chặn partial activation.
- F24-07: rollback với schema mới và dữ liệu phát sinh; kiểm chứng compatibility/snapshot plan, không đánh mất data âm thầm.
- F24-08: candidate không đọc hidden test/ground truth hoặc budget credentials ngoài scope; trusted runner giữ oracle riêng.
- F24-09: promotion/activation bị kill giữa chừng; active release pointer và data state phục hồi nhất quán, không nửa bản cũ/nửa bản mới.

#### F25 — Bảo mật, observability và performance

- F25-01: secret sentinel qua error/URL/provider body/tool output; scan logs/events/artifacts/context theo classification, không leak.
- F25-02: grants hết hạn/revoke/cross-task reuse; denial thực tế, không chỉ UI ẩn nút.
- F25-03: session→task→worker→request→attempt/operation→artifact→verification truy vết đầy đủ; UNKNOWN không bị ghi thành cause đã xác nhận.
- F25-04: tăng tải đến saturation; queue/output/memory bounded, backpressure hoạt động, cancellation còn đáp ứng.
- F25-05: đo cold/warm startup, retrieval, time-to-first-output, cancel acknowledgement, recovery và UI responsiveness; p50/p95 kèm sample count.
- F25-06: chưa có SLO thì báo measured/no-approved-threshold, không tự chế ngưỡng rồi tuyên bố production PASS.
- F25-07: retention không xóa artifacts/evidence còn tham chiếu; hết quota thì báo/park đúng, không phá khả năng audit.

#### F26 — Packaging, upgrade, rollback và CI

- F26-01: build release từ đúng SHA/lockfile; package có đủ binary/dependency của enabled features, kể cả router/capture nếu bật.
- F26-02: install clean Windows profile/VM, launch desktop + CLI/doctor; đường dẫn Unicode/space và quyền user thường.
- F26-03: upgrade từ released fixture, giữ data/config; signature/hash sai bị từ chối.
- F26-04: uninstall theo contract không xóa project/user data; rollback thực hiện được với schema đã kiểm chứng.
- F26-05: CI gọi đúng test suites và fail khi critical test fail; ignored/live/native suites được liệt kê rõ, không xanh giả.
- F26-06: product UI thể hiện maturity theo capability; engine experimental không được gắn production vì core pass.

### 5. End-to-end campaign bắt buộc

Chạy ít nhất các workflow sau nếu implementation và môi trường đáp ứng; không biến feature thiếu thành stub rồi chấm thành công:

1. E2E-CODE: task sửa bug trên repo fixture phân mảnh → retrieval → worker patches → integration → independent tests → evidence; lặp trên repo gom capability.
2. E2E-RECOVER: nhiệm vụ dài → mất UI → host crash trong lúc router xử lý → restart → tiếp tục đúng task, không duplicate external effect.
3. E2E-BROWSER: tìm dữ liệu trên web fixture → điền form sandbox → nhận server receipt → xác minh sau mất response.
4. E2E-RESEARCH: dữ liệu nhiều nguồn có mâu thuẫn → tính toán → báo cáo phân biệt fact/inference/unknown và citations.
5. E2E-RECORD: thực hiện script trên app fixture trong khi quay → pause/resume → UI crash → finalize → decode và đo quality.
6. E2E-UNITY / E2E-UNREAL: sửa project mẫu → save/reopen → native verification → recording viewport nếu capability có.
7. E2E-LEARN: run thất bại có bug tái lập → evidence → lesson/skill hoặc code candidate → beta test → candidate tốt được activate beta, stable fixture không đổi.
8. E2E-PROMOTE: trusted evaluator mô phỏng user accept trên test channel → đúng digest được promote → upgrade/rollback rehearsal.
9. E2E-COMPACTION: task nhiều bước qua nhiều compaction/restart → không mất constraints, pinned versions hoặc việc còn dang dở.

Map đầy đủ 16 acceptance scenarios ở §23 của architecture vào testcase cụ thể và evidence. Không chỉ ghi “được bao phủ bởi E2E”.

### 6. Cách triển khai và thứ tự chạy

1. Inventory + baseline + requirement matrix.
2. Discover lệnh build/test hiện có. Chạy fmt/clippy/build/test/schema/dependency gates tương ứng nếu được repo định nghĩa. Ghi nguyên command/exit status, không bịa tên binary/script.
3. Chạy suites hiện có để có baseline; lỗi môi trường tách khỏi product failure.
4. Bổ sung tests còn thiếu ưu tiên critical: duplicate effects, recovery, rights isolation, stale evidence, false success, beta→stable boundary.
5. Chạy deterministic unit/contract/component trước, rồi real-process integration, Windows native, domain E2E và bounded soak.
6. Dùng fault barriers và acknowledgements để kill đúng checkpoint; giả clock cho retry/deadline. Không dùng sleep dài để đoán trạng thái.
7. Fault fake provider phải có independent request/effect counter. Đối chiếu counter với ledger để phát hiện retry ẩn và side effect trùng.
8. Tạo fixture corruption trên bản sao/VHD có quota. Không mô phỏng hết disk bằng cách làm đầy ổ của user.
9. Soak đề xuất: một lượt 30 phút mixed workload sau smoke; có thể điều chỉnh theo budget đã ghi trước. Ghi rõ đây không chứng minh ổn định nhiều ngày. Nếu không đủ thời gian, NOT_RUN; không tự rút thời gian rồi giữ nhãn long-run PASS.
10. Khi FAIL, tái lập tối thiểu và kiểm tra oracle. Rerun có mục đích để phân biệt flaky; giữ mọi lần fail, không “rerun until green”. Không lặp suite đã đủ bằng chứng trừ khi thay đổi liên quan.
11. Cleanup process/resources thuộc run và ghi kết quả; evidence giữ nguyên. Không cleanup user files hoặc restore đè worktree người dùng.

Nếu thiếu Windows/GPU/Unity/Unreal/license, tạo runner/fixture/test instructions cần thiết ở mức có thể làm, chạy contract phần độc lập và ghi native test BLOCKED. Không dừng toàn chiến dịch để hỏi về một dependency. Không tải SDK/engine dung lượng lớn hoặc mua license ngoài phạm vi đã được cấp.

### 7. Output phải tạo trong repository

Ưu tiên thư mục evidence/test convention hiện có; nếu không có, dùng `artifacts/feature-validation/<run-id>/` và `docs/validation/`. Evidence chứa dữ liệu lớn không tự commit vào Git; source tests/fixtures nhỏ theo convention repo.

```text
manifest.json
feature_inventory.csv
requirements_traceability.csv
test_cases.json
test_results.json
suite_summary.json
commands.jsonl
failures.json
acceptance_16_mapping.csv
FINAL_REPORT.md
logs/
evidence/
repro/
```

`test_results.json` giữ cả initial result và reruns, test level, real/mock environment, expectation, actual observation và evidence. `suite_summary` chỉ dùng một latest-assessed status cho mỗi requirement để không nhân mẫu số do reruns.

Ví dụ cấu trúc một kết quả (đây là schema minh họa, không phải kết quả được phép sao chép):

```json
{
  "case_id": "F15-02",
  "requirement_refs": ["architecture:13", "architecture:14", "acceptance:2"],
  "priority": "Critical",
  "implementation_status": "IMPLEMENTED",
  "test_level": "multiprocess-integration",
  "execution_environment": "windows-real-processes-fake-provider",
  "status": "NOT_RUN",
  "expected": "Resume the original logical request; no duplicate tool effect",
  "actual": null,
  "evidence_paths": [],
  "attempt_results": [],
  "root_cause_status": "UNKNOWN"
}
```

Mỗi failure record gồm: symptom, expected/actual, first failing boundary, task/request/operation IDs, timestamps, reproducible steps, source path/function nếu xác nhận, causal evidence, alternative hypotheses, severity và suggested fix. Phân loại CONFIRMED / PROBABLE / UNKNOWN cho nguyên nhân. Không suy “model yếu” hoặc “provider chậm” chỉ từ timeout tổng.

Traceability phải đi requirement → implementation → case → run result → evidence. Một file test tồn tại không đủ coi requirement đã chạy.

### 8. Cách tính coverage và verdict

Ghi riêng:

- Tổng requirement thuộc target, số trong release scope, số ngoài scope có lý do.
- Counts PASS/FAIL/BLOCKED/NOT_IMPLEMENTED/NOT_RUN/INCONCLUSIVE/NOT_APPLICABLE; tổng phải reconcile.
- Executed conclusive pass rate = PASS/(PASS+FAIL); chỉ phản ánh phần có kết luận, không phải coverage toàn hệ.
- Verified requirement coverage = số requirement PASS / tổng requirement áp dụng trong scope. Phần thiếu/chưa chạy vẫn nằm ở mẫu số.
- Target gap count và critical gap count theo capability.
- Testcase counts, assertion counts và requirement counts là ba đại lượng khác nhau; không thay thế nhau.

Verdict riêng cho mỗi capability/release scope:

- VERIFIED_IN_SCOPE: toàn bộ requirement bắt buộc trong scope có evidence đạt, không critical fail/block/unknown. Không tự đổi thành “production-ready” nếu gate vận hành chưa chạy.
- VERIFIED_PARTIALLY: có phần đã xác minh, còn gaps ngoài phần đó; liệt kê cụ thể.
- FAILED: có violation đã xác nhận; critical violation được ưu tiên hiển thị.
- BLOCKED_OR_INCOMPLETE: chưa đủ execution/evidence để kết luận.

Toàn bộ kiến trúc đích chưa triển khai không thể FULL PASS dù tất cả test hiện có xanh. Ngược lại, một capability chưa triển khai không được ghi như bug runtime của capability đã có.

### 9. Báo cáo cuối và checkpoint tiếp tục

`FINAL_REPORT.md` bằng tiếng Việt, gồm:

1. Verdict, phạm vi, SHA/config và môi trường đã kiểm tra.
2. Bảng từng feature F01–F26: maturity, trạng thái, evidence, limitation.
3. Mapping 16 acceptance scenarios.
4. Critical/high failures và nguyên nhân đã xác nhận, probable, unknown.
5. Feature chưa có; native/live tests bị chặn; test chưa chạy.
6. Metrics và denominator trung thực; real vs mock evidence tách rõ.
7. Danh sách test/harness đã thêm, production seams nếu có, diff summary.
8. Các lệnh tái lập lỗi và chạy lại suite liên quan.
9. Danh sách sửa ưu tiên: correctness/security/recovery trước, rồi quality và performance.
10. Checkpoint cho lần tiếp theo: đã chạy gì, môi trường còn thiếu, command tiếp theo, artifacts giữ ở đâu.

Phản hồi cuối trong chat ngắn: tổng kết coverage/verdict, 5 vấn đề quan trọng nhất và đường dẫn report. Không khẳng định đã test thứ chưa chạy. Không dừng sau inventory hoặc kế hoạch; thực hiện phần đã được cấp quyền và có thể chạy đến khi đủ evidence hoặc gặp blocker thực tế.

## KẾT THÚC PROMPT
