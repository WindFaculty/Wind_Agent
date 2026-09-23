# Feature matrix

The full 20-row matrix, statuses, evidence and priority appear in `FINAL_REPORT.md` §5. Counts: COMPLETE 0; PARTIAL 10; TEST_ONLY 3; BROKEN 2; BLOCKED 2; NOT_IMPLEMENTED 3. These are audited capability rows, not a percentage of project completion.

Highest confidence classifications:
- BROKEN desktop default mission: `desktop-app/src/core.rs:568` → `desktop/src/plane.rs:120-147` sends no explicit execute without verify, while `control/handler/request_support.rs:46-55` requires one.
- TEST_ONLY browser and desktop automation: only fixture trait implementations were found in the integration crates; their tests use those fixtures.
- PARTIAL recording: true MP4 encoding from synthetic FFmpeg sources, not actual screen/audio.
- NOT_IMPLEMENTED Google native wire path: `runtime/wind-runtime/src/composition/providers.rs:205-210` returns an explicit error.
