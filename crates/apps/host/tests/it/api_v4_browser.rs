//! API v4 `browser.*` on the real host. Opening a visible browser window is
//! avoided; status and refusal of unknown runs need no Edge process.

use crate::common;

use common::ProfileFixture;
use common::v4::Client;
use serde_json::{Value, json};

fn assert_status(status: &Value) {
    assert!(status["installed"].is_boolean(), "{status}");
    if status["installed"] == true {
        assert!(
            status["edge_path"]
                .as_str()
                .is_some_and(|path| !path.is_empty()),
            "{status}"
        );
    }
    assert!(status["profile_exists"].is_boolean(), "{status}");
    assert!(status["running"].is_boolean(), "{status}");
    assert!(status["runs"].is_array(), "{status}");
    assert!(
        status["watermark"]["epoch"]
            .as_str()
            .is_some_and(|epoch| !epoch.is_empty()),
        "{status}"
    );
    assert!(status["watermark"]["seq"].as_u64().is_some(), "{status}");
    for run in status["runs"].as_array().into_iter().flatten() {
        assert!(
            run["browser_run_id"]
                .as_str()
                .is_some_and(|id| !id.is_empty()),
            "{status}"
        );
        assert!(
            run["session_id"].as_str().is_some_and(|id| !id.is_empty()),
            "{status}"
        );
        assert!(
            ["running", "waiting_owner", "paused", "closed"]
                .contains(&run["state"].as_str().unwrap_or_default()),
            "{status}"
        );
    }
}

#[test]
fn browser_status_and_unknown_run_refusals() {
    let profile = ProfileFixture::new();
    let (mut client, hello) = Client::open(&profile);
    for method in [
        "browser.status",
        "browser.profile.open",
        "browser.takeover",
        "browser.resume",
        "browser.stop",
    ] {
        assert!(
            hello["methods"]
                .as_array()
                .is_some_and(|methods| methods.iter().any(|value| value == method)),
            "{method} missing from handshake: {hello}"
        );
    }
    let status = client.call("browser.status", json!({}));
    assert_status(&status);
    assert_eq!(status["running"], false, "{status}");
    assert_eq!(status["runs"], json!([]), "{status}");

    for method in ["browser.takeover", "browser.resume", "browser.stop"] {
        let error = client.error(method, json!({ "browser_run_id": "run_khong_co" }));
        assert_eq!(error["code"], "not_found", "{method}: {error}");
        assert!(
            error["message"]
                .as_str()
                .is_some_and(|message| message.contains("Không")),
            "{method}: {error}"
        );
    }
    client.close();

    let (mut client, _) = Client::open(&profile);
    let status = client.call("browser.status", json!({}));
    assert_status(&status);
    client.close();
}
