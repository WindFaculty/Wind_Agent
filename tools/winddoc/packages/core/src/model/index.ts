import path from 'node:path';
import type { Diagnostic, WindDocConfig } from '../types.js';
import { checkModel, loadModel } from './check.js';
import { RefIndex } from './refs.js';
import type { ArchitectureModel } from './types.js';

export * from './types.js';
export { RefIndex } from './refs.js';
export { checkModel, loadModel } from './check.js';
export { renderView, type DiagramEnv } from './render.js';
export { exportLikeC4 } from './likec4.js';
export { layoutLayered, layoutColumns } from './layout.js';

/** Đọc `config.modelFile` (nếu có) và kiểm tra tham chiếu theo snapshot hiện hành. */
export function loadProjectModel(
  config: WindDocConfig,
  configDir: string,
  refs: RefIndex,
): { model: ArchitectureModel | null; relPath: string | null; diagnostics: Diagnostic[] } {
  if (!config.modelFile) return { model: null, relPath: null, diagnostics: [] };
  const rootAbs = path.resolve(configDir, config.rootDir);
  const rel = config.modelFile;
  const loaded = loadModel(path.resolve(rootAbs, rel), rel);
  if (!loaded.model) return { model: null, relPath: rel, diagnostics: loaded.diagnostics };
  return { model: loaded.model, relPath: rel, diagnostics: checkModel(loaded.model, rel, refs) };
}
