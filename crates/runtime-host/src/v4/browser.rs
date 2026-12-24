//! `browser.*` and the topic `browser`: runs over the installed Edge profile.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use windagent_api_v4::ns::browser::{
    BrowserEvent, BrowserProfileOpen, BrowserResume, BrowserRun, BrowserRunParams, BrowserStatus,
    BrowserStatusResult, BrowserStop, BrowserTakeover, BrowserTopic,
};
use windagent_protocol::v3;
use windagent_rpc::Router;

use super::{Bridge, Result, convert, error};
use crate::base::notify::HostEvent;

/// Titles of browser runs, kept from their updates so a status snapshot and an
/// event describe a run the same way. Updated only together with the event.
#[derive(Default)]
pub struct Browser {
    titles: Mutex<HashMap<String, Option<String>>>,
}

impl Browser {
    fn remember(&self, run: &BrowserRun) {
        self.titles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(run.browser_run_id.0.clone(), run.title.clone());
    }

    fn title(&self, run_id: &str) -> Option<String> {
        self.titles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(run_id)
            .cloned()
            .flatten()
    }
}

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<BrowserStatus, _, _>(|bridge, _params| async move { status(&bridge).await });
    router.handle::<BrowserProfileOpen, _, _>(|bridge, _params| async move {
        open_profile(&bridge).await
    });
    router.handle::<BrowserTakeover, _, _>(|bridge, params| async move {
        control(&bridge, params, "browser/takeover").await
    });
    router.handle::<BrowserResume, _, _>(|bridge, params| async move {
        control(&bridge, params, "browser/resume").await
    });
    router.handle::<BrowserStop, _, _>(|bridge, params| async move {
        control(&bridge, params, "browser/stop").await
    });
}

/// After the browser manager: publishes each run change as the whole run.
pub fn project(bridge: &Bridge, event: &HostEvent) {
    let HostEvent::Browser(update) = event else {
        return;
    };
    let run = BrowserRun {
        browser_run_id: update.run_id.as_str().into(),
        session_id: update.session_id.as_str().into(),
        url: (!update.url.is_empty()).then(|| update.url.clone()),
        title: update.title.clone(),
        state: convert::browser_run_state(update.state),
    };
    bridge.browser.remember(&run);
    bridge
        .hub
        .publish::<BrowserTopic>(None, &BrowserEvent::RunUpdated(run));
}

fn run(bridge: &Bridge, info: v3::BrowserRunInfo) -> BrowserRun {
    let title = bridge.browser.title(&info.run_id);
    BrowserRun {
        browser_run_id: info.run_id.into(),
        session_id: info.session_id.as_str().into(),
        url: info.url,
        title,
        state: convert::browser_run_state(info.state),
    }
}

async fn status(bridge: &Bridge) -> Result<BrowserStatusResult> {
    let watermark = bridge.hub.watermark::<BrowserTopic>(None);
    let result: v3::BrowserStatusResult = bridge
        .v3("browser/status", &v3::BrowserStatusParams {})
        .await?;
    Ok(BrowserStatusResult {
        installed: result.installed,
        edge_path: result.edge_path,
        profile_exists: result.profile_exists,
        running: result.running,
        runs: result
            .runs
            .into_iter()
            .map(|info| run(bridge, info))
            .collect(),
        watermark,
    })
}

async fn open_profile(bridge: &Bridge) -> Result<BrowserStatusResult> {
    bridge
        .v3::<_, v3::BrowserOpenProfileResult>(
            "browser/open_profile",
            &v3::BrowserOpenProfileParams {},
        )
        .await?;
    status(bridge).await
}

async fn control(bridge: &Bridge, params: BrowserRunParams, method: &str) -> Result<BrowserRun> {
    let run_id = params.browser_run_id.0;
    bridge
        .v3::<_, v3::BrowserRunResult>(
            method,
            &v3::BrowserRunParams {
                run_id: run_id.clone(),
            },
        )
        .await?;
    bridge.settled().await;
    let result: v3::BrowserStatusResult = bridge
        .v3("browser/status", &v3::BrowserStatusParams {})
        .await?;
    result
        .runs
        .into_iter()
        .find(|info| info.run_id == run_id)
        .map(|info| run(bridge, info))
        .ok_or_else(|| error::from_code(v3::ErrorCode::NotFound))
}
