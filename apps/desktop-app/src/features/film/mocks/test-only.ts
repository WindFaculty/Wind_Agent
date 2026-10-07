/**
 * Film Studio test-only mock backend.
 *
 * Production stopped registering these when the 18 `film_*` commands became
 * real (`desktop/03-film-core`): `app/bootstrap/mocks.ts` no longer imports
 * this module, and nothing under `src/features/**` (outside `mocks/`) does.
 * `src/test/mocks.ts` registers them inside `setupMockBackend()`, so the
 * feature suites keep deterministic fixtures while production falls through to
 * Tauri IPC.
 *
 * The fixtures live in `core.ts` (project/pipeline/story/script/storyboard/
 * characters), `production.ts` (scenes/shots/shooting/edit/review/artifacts)
 * and `recording.ts` (capture capability, start/stop/export, artifact attach),
 * and are imported from here only.
 */
import { registerFilmCoreMocks } from "./core";
import { registerFilmProductionMocks } from "./production";
import { registerFilmRecordingMocks } from "./recording";

/** Register every film mock handler. Call only from tests. */
export function registerFilmTestMocks(): void {
  registerFilmCoreMocks();
  registerFilmProductionMocks();
  registerFilmRecordingMocks();
}
