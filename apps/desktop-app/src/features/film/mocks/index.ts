/**
 * Mock handlers for this feature; registered from app/bootstrap/mocks.ts.
 *
 * Split in two so the film core and film production branches can work in
 * parallel without touching the same file:
 *   - `core.ts`       — project, pipeline, story, script, storyboard, characters
 *   - `production.ts` — assets tab, scenes, shots, shooting, edit, review
 */
import { registerFilmCoreMocks } from "./core";
import { registerFilmProductionMocks } from "./production";

export function registerFilmMocks(): void {
  registerFilmCoreMocks();
  registerFilmProductionMocks();
}
