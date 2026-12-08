#![cfg(windows)]

use std::time::{SystemTime, UNIX_EPOCH};

use windagent_platform::cred;
use windagent_protocol::Profile;

struct Target(String);

impl Target {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        Self(cred::target(
            Profile::Dev,
            &format!("f0b-test-{prefix}-{}-{nanos}", std::process::id()),
        ))
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        let _ = cred::delete(&self.0);
    }
}

#[test]
fn credential_round_trip_supports_unicode_and_delete_removes_it() {
    let target = Target::new("round-trip");
    let _ = cred::delete(&target.0);

    let secret = "khóa-bí-mật-✓-1234";
    cred::write(&target.0, secret).expect("write");
    assert!(cred::exists(&target.0));
    {
        let stored = cred::read(&target.0).expect("read").expect("present");
        assert_eq!(stored.as_str(), secret);
    }

    cred::delete(&target.0).expect("delete");
    assert!(!cred::exists(&target.0));
    assert!(cred::read(&target.0).expect("read after delete").is_none());
}

#[test]
fn invalid_provider_ids_are_rejected() {
    for provider in ["", "Uppercase", "has space", "has/slash", &"a".repeat(65)] {
        let target = cred::target(Profile::Dev, provider);
        assert!(cred::write(&target, "secret").is_err(), "{provider:?}");
        assert!(cred::read(&target).is_err(), "{provider:?}");
        assert!(cred::delete(&target).is_err(), "{provider:?}");
        assert!(!cred::exists(&target), "{provider:?}");
    }
}
