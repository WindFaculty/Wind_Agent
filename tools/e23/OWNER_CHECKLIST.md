# Checklist nghiệm thu PH23 — chủ dự án / owner chạy tay

> Phần máy tự động: `tools/e23/driver.py` (E14/E15/E18 dùng mock provider loopback + host thật; E23 thật do **chủ dự án** chạy với model miễn phí theo checklist này).
> Bằng chứng lưu tại `D:\data\agent-research\orca\out\ph23-evidence\` (ngoài repo, **đã che secret**). Docs chỉ chứa tóm tắt + đường dẫn, không nhúng ảnh. Mục nào chưa làm ghi đúng **"Chưa chạy"**.

## 0. Chuẩn bị (một lần)

- [ ] Cập nhật `feat/orch` tới commit đã gồm **PH13 + PH21 + PH22** (E23 chạy được ngay sau khi PH13 gộp; báo cáo PH23 chỉ đóng sau khi PH22 gộp). Ghi revision:
  `git -C <repo> rev-parse HEAD > D:\data\agent-research\orca\out\ph23-evidence\revision.txt`
- [ ] Build host (và desktop nếu làm CDP):
  `cargo build -p windagent-runtime-host` và `bun scripts/m1/cdp.ts --mode dev --profile-root D:\data\agent-research\orca\out\ph23-evidence\desktop-profile --keep` (lệnh CDP mở cửa sổ thật — chỉ owner chạy; lần đầu tự build dev desktop).
- [ ] **Model E23 = Flint v1.1 free.** Coordinator + worker nội bộ dùng đúng id trong catalog repo: `openrouter/recursive/flint-v1.1:free` (`crates/gateway/src/models.json`; cần key OpenRouter trong Credential Manager/profile). OpenCode worker dùng model free `flint-v1.1-free` qua OpenCode: repo **không** định nghĩa sẵn id `opencode/...` trong catalog/gateway, nên phải truyền `--external-model <provider/model>` đúng như OpenCode quảng cáo trên máy owner (ví dụ tham khảo `opencode/flint-v1.1-free`; ghi id thật vào `ph23-evidence\models.txt`).
- [ ] Đăng nhập **OpenCode** trên máy owner (và Codex/Claude Code/agy nếu thử thêm); không lưu key vào bằng chứng. Kiểm tra OpenCode có model free (ghi `provider/model` thật vào `models.txt`).
- [ ] Tạo profile mock riêng cho E14/E15/E18 (không dùng profile dev thật):
  `python -I tools/e23/mock_provider.py --scenario e14 --port 17871` (terminal 1)
  `python -I tools/e23/driver.py mock-profile --profile-root D:\data\agent-research\orca\out\ph23-evidence\profile-e14 --mock-url http://127.0.0.1:17871/v1 --force`
  (đổi `e14` → `e15` / `e18` cho từng ca; cổng cố định 17871 để dễ cấu hình UI).
- [ ] Trong app/host: bật `orchestration.enabled=true`, `min_free_disk_gb=0`, tắt Look around/memory upkeep cho ca mock; xác nhận `acp/agents/probe {"agent_id":"opencode"}` → `reachable:true` (cho E23/F13).

## 1. E14 — Desktop Run/DAG view (host thật + model mock + ảnh CDP)

Chạy tự động (headless, không cửa sổ, kiểm DAG 3 task hoàn thành):
- [ ] `python -I tools/e23/driver.py e14 --host-bin target\debug\windagent-runtime-host.exe --out D:\data\agent-research\orca\out\ph23-evidence\e14-driver --force`
- [ ] Kiểm `result.json` có `"ok": true`; lưu `provider-requests.jsonl`, `run-snapshots.json`, `final-run.json`.

Kiểm desktop + ảnh (với mock provider ở mục 0):
- [ ] Mở app với profile `profile-e14` (hoặc dùng CDP harness); tạo phiên **Điều phối** (`orchestrate`), gửi prompt khởi động để mock gọi `orch_plan` 3 task.
- [ ] Mở Manager → mở Run → thấy đủ 3 task trong DAG và lần lượt chuyển sang **Xong** (Task A → Task B/Task C).
- [ ] Chụp ảnh CDP: `manual\e14-01-dag.png`, `manual\e14-02-done.png`; lưu `orch/run.get` + transcript.
- [ ] Trạng thái hiện tại: **Chưa chạy**.

## 2. E15 — Hộp "Cần bạn" + decision gate (model mock + ảnh CDP)

Chạy tự động:
- [ ] `python -I tools/e23/driver.py e15 --host-bin target\debug\windagent-runtime-host.exe --out D:\data\agent-research\orca\out\ph23-evidence\e15-driver --force`
- [ ] Kiểm `gate-before.json` (task `blocked`, gate `pending`), `gate-after.json` (task `ready`), `gate-conflict.json` (`answer_conflict`), `final-run.json` (task completed).

Kiểm desktop + ảnh:
- [ ] Với mock provider (scenario `e15`), mở hộp **Cần bạn** → thấy gate "Chọn đáp án cho gate thử nghiệm?"; chụp `manual\e15-01-gate.png`.
- [ ] Chọn đáp án **A** → task tiếp tục/chạy xong, mục gate biến mất; chụp `manual\e15-02-resolved.png`.
- [ ] Trả lời lần hai (gọi lại `orch/gate.resolve` với đáp án khác từ cửa sổ/console, hoặc thao tác UI) → hiển thị đúng "đã được quyết định"/banner conflict; chụp `manual\e15-03-conflict.png`.
- [ ] Trạng thái hiện tại: **Chưa chạy**.

## 3. E18 — Ghi chú review gửi một lượt (mock + ảnh CDP)

Chạy tự động (kiểm prompt gộp + đúng 1 request/1 user message):
- [ ] `python -I tools/e23/driver.py e18 --host-bin target\debug\windagent-runtime-host.exe --out D:\data\agent-research\orca\out\ph23-evidence\e18-driver --force`
- [ ] Kiểm `result.json` `"ok": true`, `review-prompt.txt` có 3 ghi chú ở 2 tệp đúng thứ tự, ghi chú resolved bị loại.

Kiểm desktop + ảnh:
- [ ] Mở ChangeSet/Review, thêm 3 ghi chú ở 2 tệp, bấm Gửi chọn phiên đích; chụp `manual\e18-01-notes.png`, `manual\e18-02-sent.png`.
- [ ] Kiểm phiên nhận **đúng một** tin nhắn gộp (chat/session transcript) và model mock trả lời "Đã nhận 3 ghi chú review cùng lúc.".
- [ ] Trạng thái hiện tại: **Chưa chạy**.

## 4. F13 thủ công — Worker OpenCode thật (model miễn phí)

- [ ] Probe `acp:opencode`; chạy Run trộn 1 task `internal` + 1 task `acp:opencode` (model miễn phí, `isolation:"worktree"`).
- [ ] Lưu `orch/run.get`, 2 dispatch `completed`, 2 ChangeSet, 2 thư `worker_done`, coordinator thức đúng 2 lần, log MCP `ask`/`note`/`done`, không có raw token trong log/DB; worktree + `orchestration/targets/<dispatch_id>` dọn sạch.
- [ ] Ghi bằng chứng vào `D:\data\agent-research\orca\out\ph13-manual.md` + ảnh `manual\f13-*.png`; thử thêm ca permission pause nếu OpenCode gửi `session/request_permission`.
- [ ] Trạng thái hiện tại: **Chưa chạy** (chờ PH13 code).

## 5. E23 thật — Kịch bản tổng (flint-v1.1-free, trộn internal + OpenCode) — **chủ dự án chạy**

- [ ] Chuẩn bị repo + profile thật:
  `python -I tools/e23/driver.py prepare --out D:\data\agent-research\orca\out\ph23-evidence\repo-e23 --force --run-tests`
  Tạo profile riêng `ph23-evidence\profile-e23` với catalog/credential cho `openrouter/recursive/flint-v1.1:free` (OpenRouter) và OpenCode đã đăng nhập + có model free `flint-v1.1-free`; ghi id model vào `models.txt`. Không dùng chung profile dev.
- [ ] Chạy driver E23 (tự ghi `rpc.jsonl`, `operator-actions.jsonl`, snapshots, `final-run.json`, `changesets.json`, `repo-tests.txt`, session/log đã che secret). Mặc định coordinator + worker nội bộ là `openrouter/recursive/flint-v1.1:free`; **bắt buộc** truyền `--external-model` đúng id OpenCode:
  ```powershell
  python -I tools/e23/driver.py e23 `
    --host-bin target\debug\windagent-runtime-host.exe `
    --profile-root D:\data\agent-research\orca\out\ph23-evidence\profile-e23 `
    --repo D:\data\agent-research\orca\out\ph23-evidence\repo-e23 `
    --out D:\data\agent-research\orca\out\ph23-evidence\e23-real --force `
    --external-agent opencode `
    --external-model opencode/flint-v1.1-free `
    --operator-fallback
  ```
  (thay `opencode/flint-v1.1-free` bằng id OpenCode thật nếu khác; có thể bỏ `--operator-fallback` để đo mức tự chủ — mọi thao tác RPC dự phòng/prompt theo giai đoạn được ghi vào `operator-actions.jsonl` và báo cáo.)
- [ ] Kiểm `result.json`: `"ok": true`; 4 task (`stats-core`, `stats-cli`, `stats-tests`, `stats-docs`) `completed`; đúng 1 câu hỏi + 1 câu trả lời; gate `#tag` resolved; `stats-tests` có dispatch `failed` + dispatch retry `retry_of` `completed`; `changesets_count >= 1`; `repo_tests_ok: true`.
- [ ] Chụp ảnh desktop (nếu chạy kèm desktop) `screenshots\e23-*.png`; lưu transcript/session + log/audit đã che secret; ghi `ph23-evidence\README.md` tóm tắt từng bước, model, revision, thao tác operator (nếu có), ca "Chưa chạy"/lỗi.
- [ ] Kiểm tra lại bằng chứng không chứa secret (`wao_`, `sk-`, `Bearer`, `api_key`…); không copy raw token.
- [ ] Trạng thái hiện tại: **Chưa chạy** (chờ PH13 gộp; đóng báo cáo sau khi PH22 gộp).

## 6. Benchmark SWE-bench Lite — 26 bài sạch, **chỉ chạy WindAgent** (chủ dự án chạy)

> Chốt: chỉ chạy WindAgent trên 26 bài sạch (`sympy27.txt` trừ `sympy__sympy-19254`), so với baseline đã ghi, **không chạy lại direct**; ngưỡng đạt **≥ 18/26**. Model: `openrouter/recursive/flint-v1.1:free`. Mọi thứ nằm ngoài repo dưới `SWE_BENCH_HOME` (đề xuất `D:\data\swe\bench`); hiện `D:\data\swe` chưa có nên phải **dựng lại** theo `tools/bench/README.md`.

- [ ] **Dựng lại `SWE_BENCH_HOME`** (vài GB đĩa; kiểm ổ D: còn đủ chỗ):
  1. Tạo `D:\data\swe\bench\config.json` (theo `tools/bench/README.md`):
     ```json
     {
       "lite": "D:/data/swe/lite.json",
       "repos": { "sympy/sympy": "D:/data/swe/repos/sympy" },
       "pythons": { "sympy/sympy": "D:/data/swe/.venv-sympy/Scripts/python.exe" }
     }
     ```
  2. Lấy SWE-bench Lite rows (JSON array các instance `sympy__sympy-*` có `instance_id, repo, base_commit, patch, test_patch, FAIL_TO_PASS, PASS_TO_PASS, problem_statement`) → `D:\data\swe\lite.json`; clone đầy đủ `sympy/sympy` → `D:\data\swe\repos\sympy`; tạo venv Python 3.9 + `mpmath==1.3.0` + `pytest` → `D:\data\swe\.venv-sympy`.
  3. Validate từng bài (bỏ `sympy__sympy-19254`), ví dụ:
     ```powershell
     $env:SWE_BENCH_HOME = "D:\data\swe\bench"
     $ids = Get-Content tools/bench/sympy27.txt | Where-Object { $_ -ne "sympy__sympy-19254" }
     foreach ($id in $ids) { python -I tools/bench/swe.py validate $id }
     ```
     (26 bài phải có `valid\<id>.json`; nếu cần mạng để lấy dữ liệu thì làm bước này trước, khi chạy agent phải offline.)
- [ ] Build bench binary và chạy WindAgent (chỉ WindAgent, label `windagent@ph23`):
  ```powershell
  cargo test -p windagent-runtime-host --test bench_swebench --no-run
  $env:WA_SWE_TEST = "<đường dẫn target\debug\deps\bench_swebench-*.exe in ra>"
  python -I tools/bench/run.py windagent openrouter/recursive/flint-v1.1:free @ids --timeout 1500 --label windagent@ph23
  ```
- [ ] Kiểm nhiễm mạng + báo cáo:
  ```powershell
  python -I tools/bench/netcheck.py openrouter/recursive/flint-v1.1:free windagent@ph23
  python -I tools/bench/report.py openrouter/recursive/flint-v1.1:free tools/bench/sympy27.txt --wa=windagent@ph23 --exclude=sympy__sympy-19254
  ```
  (không chạy `direct`; so với baseline đã ghi `windagent@f0` 18/26, direct 19/26, retention 0.947.)
- [ ] **Điều kiện đạt:** WindAgent **≥ 18/26**; `netcheck.py` không có lượt đạt dữ liệu mạng nào (bài bị nhiễm phải loại khỏi so sánh và ghi rõ); lưu toàn bộ `results.jsonl`, `out\...\windagent@ph23\*`, output `report.py` vào `ph23-evidence\bench\`.
- [ ] Trạng thái hiện tại: **Chưa chạy**.

## 7. Kiểm tra tổng & đóng PH23

- [ ] `bun run check` → exit 0; lưu `ph23-evidence\check.log`.
- [ ] `bun run test` chạy **đầy đủ một lần** → pass; lưu `ph23-evidence\test.log`; ghi rõ ca nào lỗi vì môi trường (VM/WHP/mạng) — không bỏ qua âm thầm.
- [ ] Cập nhật chip trạng thái từng phase trong `docs/roadmap/orchestration-roadmap.html`, thêm trang báo cáo triển khai vào `docs/` (`nav.json` + `winddoc sync`); docs chỉ tóm tắt + đường dẫn bằng chứng (không nhúng ảnh); ghi rõ ca "Chưa chạy" và các thao tác operator (nếu có).
