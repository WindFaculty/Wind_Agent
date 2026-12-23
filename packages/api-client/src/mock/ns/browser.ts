/**
 * Browser status of the sample host. No browser process runs in the mock:
 * the profile is only a flag, and no run exists to take over or stop.
 */
import { fail } from "../fail";
import type { Handlers } from "../server";
import type { Store } from "../state";

interface BrowserState {
  profileExists: boolean;
}

const states = new WeakMap<Store, BrowserState>();

function stateOf(store: Store): BrowserState {
  let state = states.get(store);
  if (!state) {
    state = { profileExists: false };
    states.set(store, state);
  }
  return state;
}

const EDGE_PATH = "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe";

export const browserHandlers = {
  "browser.status": (_params, { host }) => {
    const state = stateOf(host.store);
    return {
      installed: true,
      edge_path: EDGE_PATH,
      profile_exists: state.profileExists,
      running: false,
      runs: [],
      watermark: host.bus.watermark("browser"),
    };
  },
  "browser.profile.open": (_params, { host }) => {
    const state = stateOf(host.store);
    state.profileExists = true;
    return {
      installed: true,
      edge_path: EDGE_PATH,
      profile_exists: state.profileExists,
      running: false,
      runs: [],
      watermark: host.bus.watermark("browser"),
    };
  },
  "browser.takeover": ({ browser_run_id }) => {
    fail("not_found", `Không tìm thấy phiên trình duyệt ${browser_run_id}.`, {
      state: browser_run_id,
    });
  },
  "browser.resume": ({ browser_run_id }) => {
    fail("not_found", `Không tìm thấy phiên trình duyệt ${browser_run_id}.`, {
      state: browser_run_id,
    });
  },
  "browser.stop": ({ browser_run_id }) => {
    fail("not_found", `Không tìm thấy phiên trình duyệt ${browser_run_id}.`, {
      state: browser_run_id,
    });
  },
} satisfies Handlers;
