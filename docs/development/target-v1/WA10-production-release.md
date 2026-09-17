# WA10 — Production, nâng cấp và vận hành phục hồi

Trạng thái: **PLANNED**. Nguồn: kiến trúc đích §3, §14, §17–20, §22–24.
Đọc trước: [quy ước](README.md), [WA09](WA09-evolution-beta.md).

## Mục tiêu và đầu vào

Có bộ cài/artifacts xác minh được, upgrade/rollback/backup/restore đã diễn tập, runbook và evidence bundle cho capability được công bố. Gate đầu vào: WA09 trust/promotion; baseline correctness, control/recovery và domain suites đúng phạm vi phát hành.

Production là maturity từng capability: coding/desktop có thể stable, recording beta, Unreal experimental. Capability blocked không được gắn nhãn production để kịp release; vẫn phải giữ hard gates cho các đường chạy đang bật.

## File đích và vùng mở rộng

Hiện có các entrypoint `scripts/{install,package,release-gate,uninstall}.ps1`; kiểm nội dung sau WA02 trước khi mở rộng, không tạo pipeline song song không owner.

```text
apps/supervisor/src/{bootstrap,updates,health,recovery}/
platform/storage/src/{backup,restore}/
docs/operations/target-v1/
  installation.md, upgrade-rollback.md, backup-restore.md
  recovery-runbook.md, incident-response.md, support-matrix.md
evaluation/release/                 manifest/gate/evidence aggregation
tests/system/{installation,upgrade,restore,soak}/
artifacts/evidence/target-v1/WA10/<run-id>/
```

Supervisor chọn release/lifecycle; platform làm snapshot mechanics; owner capability reconcile business state. Không cho restore script tự suy operation đã hoàn tất chỉ từ process exit code.

## WA10.P1 — Release scope, SLO và installer spike

**Đầu vào:** domain maturity reports, hardware baseline, candidate manifest.

1. `WA10.P1.T1`: chốt OS/architecture/GPU/app versions và maturity matrix; map S01–S16 tới scope phát hành, N/A có lý do cụ thể.
2. `WA10.P1.T2`: chốt ngưỡng đo responsiveness/cancel/recovery/memory/recording, RPO/RTO và soak duration từ baseline trước chạy acceptance. Phân biệt process-crash và power-loss promises, SQLite synchronous profile tương ứng.
3. `WA10.P1.T3`: spike packaging/signing/install/update/uninstall trên clean Windows, permission model, path có khoảng trắng/Unicode và thiếu prerequisite/network.
4. `WA10.P1.T4`: onboarding budget/grants/privacy/channel theo lựa chọn người dùng; không tự cấp admin/full access hoặc suy paid budget từ key/số dư cũ.

**Đầu ra:** release acceptance profile và installer ADR. **Gate:** scope/ngưỡng/thiết bị khóa trước chiến dịch; signing prerequisite thiếu phải báo blocked cho signed-release gate.

## WA10.P2 — Artifact integrity và cài đặt

**Đầu vào:** P1 và WA09 immutable manifests.

1. `WA10.P2.T1`: package runtime/router/integrations/UI/skills cùng manifest/hashes, dependency/license inventory và version metadata; build reproducibility ghi mức đã xác minh.
2. `WA10.P2.T2`: ký artifacts bằng authority ngoài candidate; verify signature/hash trước install/activation. Final distributable được kiểm thử nguyên trạng sau signing/packaging; không rebuild sau acceptance.
3. `WA10.P2.T3`: installer tách binaries/data/channels/logs, ACL đúng, không overwrite user workspaces. Uninstall mặc định giữ dữ liệu hoặc theo lựa chọn explicit, không silently xóa backups.
4. `WA10.P2.T4`: bootstrap phục hồi supervisor, kiểm integrity, health và restart ceiling; doctor báo diagnostics an toàn, không lộ credential.

**Đầu ra:** signed package/installer và clean-machine test. **Gate:** tải/copy artifact lỗi hoặc signature sai bị reject; fresh install chạy scripted mission không cần dev environment.

## WA10.P3 — Upgrade và migration compatibility

**Đầu vào:** tested installer, old supported versions và schema matrix.

1. `WA10.P3.T1`: validate release manifest, free disk, backup, current pins và schema preconditions; drain tasks hoặc giữ binary cũ cho task đang chạy theo compatibility.
2. `WA10.P3.T2`: migrate append-only/expand-contract; channel activation atomic; router pending requests và capture sessions không mất vì updater terminate bừa.
3. `WA10.P3.T3`: kill updater/host/supervisor tại download/verify/migrate/activate/health boundaries; recovery chọn version/schema nhất quán.
4. `WA10.P3.T4`: rollback có policy theo schema; restore-data path báo phần dữ liệu mới có thể mất. Release selection đổi không hoàn tác side effect ngoài máy.

**Đầu ra:** upgrade matrix old→new/rollback và evidence. **Gate:** mọi đường nâng cấp được công bố đã qua rehearsal; unsupported downgrade bị chặn rõ.

## WA10.P4 — Backup/restore đa store và retention

**Đầu vào:** wind.db/router.db/artifact refs/pinned manifests và effect ledger.

1. `WA10.P4.T1`: backup manifest ghi database snapshots, schema/release versions, artifact hashes, event watermarks và external-operation references. Chốt quiesce hoặc reconciliation rule đa store.
2. `WA10.P4.T2`: tạo backup bằng consistent snapshot mechanics; verify hashes/refs, encrypted/access-controlled theo dữ liệu, không gom toàn bộ secret vào archive mặc định.
3. `WA10.P4.T3`: restore vào vùng tách biệt; invalidate leases/ownership generations, resolve credentials lại, rebuild index và reconcile router/external effects trước resume.
4. `WA10.P4.T4`: trường hợp gửi effect sau backup nhưng trước crash phải query external state/ID hoặc giữ OUTCOME_UNKNOWN; tuyệt đối không dùng snapshot cũ để blind replay.
5. `WA10.P4.T5`: retention giữ artifact được task/lesson/candidate tham chiếu; kiểm archive thiếu file, DB corruption, disk full và denied access. Đo RPO/RTO thực, không suy từ test count.

**Đầu ra:** restore rehearsal và runbook. **Gate:** một máy/profile mới restore đọc được task/artifacts; unresolved effect không tự dispatch.

## WA10.P5 — Soak, quan sát và vận hành sự cố

**Đầu vào:** final package, profiles P1 và feature maturity matrix.

1. `WA10.P5.T1`: soak mixed workload coding/delegation/browser/recording/engine theo capability bật; inject quota/disk/network failure, process crash và compaction.
2. `WA10.P5.T2`: trace session→task→attempt→worker→model/physical attempt hoặc operation→receipt→artifact→verification. Đo queue/quota wait/TTFT/idle/tool time/intervention/resource/recovery và redact ngay đầu vào logs.
3. `WA10.P5.T3`: verify bounded blocking pool/writer queues, slow consumers và memory limits; UI không freeze vì model/encode/SQLite blocking.
4. `WA10.P5.T4`: runbook gồm startup failure, stuck unknown effect, missing artifact, low disk, corrupted DB, router unreachable, beta breach suspicion, emergency stop và credential revoke.
5. `WA10.P5.T5`: một người/AI khác thực hiện recovery từ runbook với fixture, ghi bước còn phải đoán để sửa tài liệu.

**Đầu ra:** soak report, diagnostics/support bundle an toàn, runbooks đã thử. **Gate:** SLO khóa trước đạt; không mất task khỏi ledger; mọi intervention được ghi thật.

## WA10.P6 — Release gate và bàn giao cuối

**Đầu vào:** P2–P5 evidence, WA09 user acceptance và tested digest.

1. `WA10.P6.T1`: aggregate S01–S16 cùng capability suites, compatibility/security/restore evidence; manifest chỉ tới revision/config/artifact hashes thực.
2. `WA10.P6.T2`: kiểm no critical unknown trong scope stable; NOT_RUN/BLOCKED không được tính pass. Capability chưa đủ evidence hạ maturity/disable, ghi release notes đúng.
3. `WA10.P6.T3`: release notes nêu tính năng, known limits, supported versions, upgrade/rollback/data-loss implications và nơi xem diagnostics.
4. `WA10.P6.T4`: promote đúng digest user đã chấp nhận qua supervisor; lưu signed release manifest và acceptance record. Không tự coi viết xong runbook là đã được user duyệt stable.

**Đầu ra:** release evidence bundle, operator handoff và maturity catalog. **Gate:** clean-machine install/upgrade/restore và toàn bộ hard gates pass cho scope phát hành.

| ID | Tình huống | Oracle |
|---|---|---|
| WA10-T01 | Clean install, tampered artifact, uninstall | Install verified artifact; tamper bị chặn; data policy đúng |
| WA10-T02 / S14 | Restore khi external effect unknown | Không blind replay; leases invalid, index rebuild |
| WA10-T03 / S13 | Upgrade crash + schema rollback | Release/schema nhất quán, đúng accepted digest |
| WA10-T04 / S15–S16 | Soak + resource exhaustion + compaction | Bounded, reason/evidence đầy đủ, goal/grants/pins giữ đúng |
| WA10-T05 | Emergency stop + supervisor recovery | Revoke/stop đúng semantics; ledger giữ nguyên |
| WA10-T06 | Toàn bộ S01–S16 trong scope | Có runner/evidence; capability unsupported ghi rõ |

## Rollback và kết thúc chương trình

Khi release gate fail, giữ last-good stable, dừng rollout và sửa candidate mới; không sửa artifacts đã ký tại chỗ. Rollback theo schema/backup plan đã thử, preserve operation ledger và reconcile trước resume. Chỉ kết thúc WA10 sau khi có artifacts, runbooks, evidence và acceptance tương ứng; kế hoạch này tự nó không phải chứng nhận production.

Chia PR: installer/integrity → upgrade → backup/restore → observability/runbooks → soak/release report. Những cải tiến sau release trở thành candidate mới với cùng gate; không phải mọi run đều phải tạo thay đổi.
