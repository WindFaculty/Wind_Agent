//! Deterministic desktop fixture application ("WindPad").
//!
//! Models open document -> edit field -> save artifact -> reopen/verify, plus
//! the failure modes the gate must fail closed on: hung, closed and protected
//! (elevation) windows.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use serde_json::{json, Value};

use wind_integration_sdk::ArtifactRef;
use wind_kernel::Timestamp;

use crate::bridge::{
    AppIdentity, AppStatus, Bounds, BridgeError, Control, DesktopBridge, WindowIdentity,
};
use crate::observation::DesktopObservation;

/// Fixed observation instant for deterministic tests.
pub fn fixture_time() -> Timestamp {
    Timestamp::parse("2026-09-18T00:00:00Z").expect("fixed timestamp")
}

#[derive(Debug, Clone)]
pub struct FixtureDesktopBridge {
    app: Option<String>,
    status: AppStatus,
    process_id: u32,
    process_generation: u64,
    window_handle: String,
    workspace: String,
    dpi: u32,
    window_bounds: Bounds,
    document: String,
    revision: u64,
    layout_revision: u64,
    focused_control: Option<String>,
    saved: BTreeMap<String, String>,
    coordinate_clicks: usize,
    set_text_count: usize,
    user_takeover: bool,
}

impl Default for FixtureDesktopBridge {
    fn default() -> Self {
        Self::seed()
    }
}

impl FixtureDesktopBridge {
    pub fn seed() -> Self {
        Self {
            app: None,
            status: AppStatus::Running,
            process_id: 4242,
            process_generation: 1,
            window_handle: "0xwinpad".to_string(),
            workspace: "D:/windpad-workspace".to_string(),
            dpi: 96,
            window_bounds: Bounds {
                x: 100,
                y: 100,
                width: 800,
                height: 600,
            },
            document: "draft".to_string(),
            revision: 1,
            layout_revision: 1,
            focused_control: Some("Body".to_string()),
            saved: BTreeMap::new(),
            coordinate_clicks: 0,
            set_text_count: 0,
            user_takeover: false,
        }
    }

    pub fn coordinate_clicks(&self) -> usize {
        self.coordinate_clicks
    }

    pub fn set_text_count(&self) -> usize {
        self.set_text_count
    }

    pub fn document(&self) -> &str {
        &self.document
    }

    pub fn saved(&self, path: &str) -> Option<&str> {
        self.saved.get(path).map(String::as_str)
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn layout_revision(&self) -> u64 {
        self.layout_revision
    }

    pub fn dpi(&self) -> u32 {
        self.dpi
    }

    pub fn window_handle(&self) -> &str {
        &self.window_handle
    }

    pub fn process_generation(&self) -> u64 {
        self.process_generation
    }

    pub fn workspace(&self) -> &str {
        &self.workspace
    }

    /// The stable application identity (AC09).
    pub fn app_identity(&self) -> AppIdentity {
        AppIdentity::of(&self.identity())
    }

    /// Simulate a focus/DPI/layout change (WA05-T04).
    pub fn mutate_environment(&mut self) {
        self.dpi += 24;
        self.layout_revision += 1;
        self.revision += 1;
        self.focused_control = Some("Title".to_string());
    }

    /// Simulate an application restart: a new PID, a new generation and a new
    /// window handle for the same title (AC09).
    pub fn restart_process(&mut self) {
        self.process_id += 1_000;
        self.process_generation += 1;
        self.window_handle = format!("0xwinpad-{}", self.process_generation);
        self.revision += 1;
    }

    /// Simulate the user grabbing the mouse/keyboard, which pauses automation.
    pub fn set_user_takeover(&mut self, takeover: bool) {
        self.user_takeover = takeover;
    }

    pub fn set_status(&mut self, status: AppStatus) {
        self.status = status;
    }

    fn identity(&self) -> WindowIdentity {
        WindowIdentity {
            process_id: self.process_id,
            process_generation: self.process_generation,
            window_title: "WindPad".to_string(),
            window_handle: self.window_handle.clone(),
            workspace: self.workspace.clone(),
            dpi: self.dpi,
            bounds: self.window_bounds,
        }
    }

    fn controls(&self) -> Vec<Control> {
        let title_bounds = Bounds {
            x: 110,
            y: 110,
            width: 300,
            height: 30,
        };
        let body_bounds = Bounds {
            x: 110,
            y: 160,
            width: 700,
            height: 300,
        };
        vec![
            Control {
                name: "Title".to_string(),
                control_type: "Text".to_string(),
                bounds: title_bounds,
                enabled: true,
                value: "WindPad".to_string(),
            },
            Control {
                name: "Body".to_string(),
                control_type: "Edit".to_string(),
                bounds: body_bounds,
                enabled: true,
                value: self.document.clone(),
            },
            Control {
                name: "SaveButton".to_string(),
                control_type: "Button".to_string(),
                bounds: Bounds {
                    x: 720,
                    y: 470,
                    width: 90,
                    height: 30,
                },
                enabled: true,
                value: "Save".to_string(),
            },
        ]
    }

    fn guard(&self) -> Result<(), BridgeError> {
        if self.app.is_none() {
            return Err(BridgeError::NotAttached);
        }
        if self.user_takeover {
            return Err(BridgeError::UserTakeover);
        }
        match self.status {
            AppStatus::Running => Ok(()),
            AppStatus::Hung => Err(BridgeError::Hung),
            AppStatus::Closed => Err(BridgeError::WindowGone),
            AppStatus::Protected => Err(BridgeError::Protected),
        }
    }

    fn observation(&self) -> DesktopObservation {
        DesktopObservation {
            identity: self.identity(),
            controls: self.controls(),
            screenshot_ref: format!("shot://winpad/{}", self.revision),
            observed_at: fixture_time(),
            revision: self.revision,
            layout_revision: self.layout_revision,
            focused_control: self.focused_control.clone(),
            status: self.status,
        }
    }
}

impl DesktopBridge for FixtureDesktopBridge {
    fn status(&self) -> AppStatus {
        self.status
    }

    fn attach(&mut self, app: &str) -> Result<WindowIdentity, BridgeError> {
        if app != "WindPad" {
            return Err(BridgeError::AppNotFound(app.to_string()));
        }
        self.app = Some(app.to_string());
        Ok(self.identity())
    }

    fn observe(&mut self) -> Result<DesktopObservation, BridgeError> {
        if self.app.is_none() {
            return Err(BridgeError::NotAttached);
        }
        if self.status == AppStatus::Closed {
            return Err(BridgeError::WindowGone);
        }
        Ok(self.observation())
    }

    fn focus(&mut self, control: &str) -> Result<(), BridgeError> {
        self.guard()?;
        if self.controls().iter().all(|entry| entry.name != control) {
            return Err(BridgeError::ControlNotFound(control.to_string()));
        }
        self.focused_control = Some(control.to_string());
        self.revision += 1;
        Ok(())
    }

    fn set_text(&mut self, control: &str, value: &str) -> Result<(), BridgeError> {
        self.guard()?;
        if control != "Body" {
            return Err(BridgeError::ControlNotFound(control.to_string()));
        }
        self.document = value.to_string();
        self.set_text_count += 1;
        self.revision += 1;
        Ok(())
    }

    fn save_artifact(&mut self, path: &str) -> Result<ArtifactRef, BridgeError> {
        self.guard()?;
        if path.trim().is_empty() {
            return Err(BridgeError::Save("path is empty".to_string()));
        }
        self.saved.insert(path.to_string(), self.document.clone());
        self.revision += 1;
        Ok(ArtifactRef::new(
            format!("art_{}", self.saved.len()),
            "document",
        ))
    }

    fn reopen_and_verify(&mut self, path: &str) -> Result<Value, BridgeError> {
        self.guard()?;
        match self.saved.get(path) {
            Some(content) => Ok(json!({
                "path": path,
                "content": content,
                "document": self.document,
            })),
            None => Err(BridgeError::Reopen(format!("{path} was not saved"))),
        }
    }

    fn click_coordinates(
        &mut self,
        x: i32,
        y: i32,
        expected: &WindowIdentity,
    ) -> Result<(), BridgeError> {
        self.guard()?;
        if expected.window_handle != self.window_handle
            || expected.process_id != self.process_id
            || expected.process_generation != self.process_generation
            || expected.workspace != self.workspace
        {
            return Err(BridgeError::StaleTarget {
                reason: format!(
                    "expected pid {} gen {} hwnd {:?}, found pid {} gen {} hwnd {:?}",
                    expected.process_id,
                    expected.process_generation,
                    expected.window_handle,
                    self.process_id,
                    self.process_generation,
                    self.window_handle,
                ),
            });
        }
        let _ = (x, y);
        self.coordinate_clicks += 1;
        Ok(())
    }
}

/// Shared fixture handle for tests.
#[derive(Clone)]
pub struct SharedDesktop(pub Rc<RefCell<FixtureDesktopBridge>>);

impl SharedDesktop {
    pub fn new(fixture: Rc<RefCell<FixtureDesktopBridge>>) -> Self {
        Self(fixture)
    }
}

impl DesktopBridge for SharedDesktop {
    fn status(&self) -> AppStatus {
        self.0.borrow().status()
    }

    fn attach(&mut self, app: &str) -> Result<WindowIdentity, BridgeError> {
        self.0.borrow_mut().attach(app)
    }

    fn observe(&mut self) -> Result<DesktopObservation, BridgeError> {
        self.0.borrow_mut().observe()
    }

    fn focus(&mut self, control: &str) -> Result<(), BridgeError> {
        self.0.borrow_mut().focus(control)
    }

    fn set_text(&mut self, control: &str, value: &str) -> Result<(), BridgeError> {
        self.0.borrow_mut().set_text(control, value)
    }

    fn save_artifact(&mut self, path: &str) -> Result<ArtifactRef, BridgeError> {
        self.0.borrow_mut().save_artifact(path)
    }

    fn reopen_and_verify(&mut self, path: &str) -> Result<Value, BridgeError> {
        self.0.borrow_mut().reopen_and_verify(path)
    }

    fn click_coordinates(
        &mut self,
        x: i32,
        y: i32,
        expected: &WindowIdentity,
    ) -> Result<(), BridgeError> {
        self.0.borrow_mut().click_coordinates(x, y, expected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_edit_save_reopen_flow() {
        let mut app = FixtureDesktopBridge::seed();
        app.attach("WindPad").unwrap();
        app.set_text("Body", "final text").unwrap();
        let artifact = app.save_artifact("doc.txt").unwrap();
        assert_eq!(artifact.kind, "document");
        let reopened = app.reopen_and_verify("doc.txt").unwrap();
        assert_eq!(reopened["content"], "final text");
        assert_eq!(app.document(), "final text");
    }

    #[test]
    fn hung_closed_and_protected_fail_closed() {
        let mut app = FixtureDesktopBridge::seed();
        app.attach("WindPad").unwrap();
        app.set_status(AppStatus::Hung);
        assert!(matches!(app.set_text("Body", "x"), Err(BridgeError::Hung)));
        app.set_status(AppStatus::Closed);
        assert!(matches!(app.observe(), Err(BridgeError::WindowGone)));
        app.set_status(AppStatus::Protected);
        assert!(matches!(
            app.save_artifact("x"),
            Err(BridgeError::Protected)
        ));
    }

    #[test]
    fn unknown_application_is_not_attached() {
        let mut app = FixtureDesktopBridge::seed();
        assert!(matches!(
            app.attach("Notepad"),
            Err(BridgeError::AppNotFound(_))
        ));
    }

    #[test]
    fn a_restart_changes_the_application_identity() {
        let mut app = FixtureDesktopBridge::seed();
        app.attach("WindPad").unwrap();
        let before = app.app_identity();
        app.restart_process();
        let after = app.app_identity();
        assert_ne!(before, after);
        assert!(!before.matches(&app.observe().unwrap().identity));
    }

    #[test]
    fn user_takeover_pauses_automation() {
        let mut app = FixtureDesktopBridge::seed();
        app.attach("WindPad").unwrap();
        app.set_user_takeover(true);
        assert!(matches!(
            app.set_text("Body", "x"),
            Err(BridgeError::UserTakeover)
        ));
        app.set_user_takeover(false);
        assert!(app.set_text("Body", "x").is_ok());
    }
}
