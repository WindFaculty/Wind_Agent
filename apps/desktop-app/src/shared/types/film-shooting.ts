/**
 * Shooting render contract (desktop/11-film-unreal).
 *
 * The renderer names the film and the shot; the host resolves the Unreal
 * project from its engine probe (env `WIND_UNREAL_PROJECT` or a bounded
 * `.uproject` scan of the workspace), so no path crosses the IPC boundary.
 */
export interface RenderShotQuery {
  filmId: string;
  shotId: string;
}
