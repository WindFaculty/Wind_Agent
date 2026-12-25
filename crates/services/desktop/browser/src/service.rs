//! The browser contract over [`BrowserManager`].

use std::path::Path;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use windagent_desktop_api::{
    ActionPageResult, Browser, BrowserError, BrowserRunInfo, BrowserSearchItem,
    BrowserStatusResult, BrowserTargetFacts, CompletedDownload, DownloadRetrigger, RequestGuard,
    ResearchTab, RunWaitOutcome, ScreenshotResult, SnapshotResult, TabCommand, TabsResult,
};
use windagent_types::SessionId;

use crate::BrowserManager;

impl BrowserManager {
    /// This browser, as sessions see it.
    #[must_use]
    pub fn shared(self: &Arc<Self>) -> Arc<dyn Browser> {
        Arc::new(Shared(Arc::clone(self)))
    }
}

struct Shared(Arc<BrowserManager>);

impl Browser for Shared {
    fn status(&self) -> BoxFuture<'_, Result<BrowserStatusResult, BrowserError>> {
        Box::pin(async move { Ok(self.0.status().await) })
    }

    fn open_profile<'a>(&'a self) -> BoxFuture<'a, Result<(), BrowserError>> {
        Box::pin(BrowserManager::open_profile(&self.0))
    }

    fn takeover<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<(), BrowserError>> {
        Box::pin(BrowserManager::takeover(&self.0, run_id))
    }

    fn resume<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<(), BrowserError>> {
        Box::pin(BrowserManager::resume(&self.0, run_id))
    }

    fn stop<'a>(&'a self, run_id: &'a str) -> BoxFuture<'a, Result<(), BrowserError>> {
        Box::pin(BrowserManager::stop(&self.0, run_id))
    }

    fn discard_session<'a>(&'a self, session_id: &'a SessionId) -> BoxFuture<'a, ()> {
        Box::pin(BrowserManager::discard_session(&self.0, session_id))
    }

    fn stop_session<'a>(&'a self, session_id: &'a SessionId) -> BoxFuture<'a, ()> {
        Box::pin(BrowserManager::stop_session(&self.0, session_id))
    }

    fn set_waiting_owner<'a>(
        &'a self,
        session_id: &'a SessionId,
        waiting: bool,
    ) -> BoxFuture<'a, ()> {
        Box::pin(BrowserManager::set_waiting_owner(
            &self.0, session_id, waiting,
        ))
    }

    fn wait_if_paused_for_session<'a>(
        &'a self,
        session_id: &'a SessionId,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<RunWaitOutcome, BrowserError>> {
        Box::pin(BrowserManager::wait_if_paused_for_session(
            &self.0, session_id, cancel,
        ))
    }

    fn run_cancel_token<'a>(
        &'a self,
        session_id: &'a SessionId,
    ) -> BoxFuture<'a, Option<CancellationToken>> {
        Box::pin(BrowserManager::run_cancel_token(&self.0, session_id))
    }

    fn current_run_info<'a>(
        &'a self,
        session_id: &'a SessionId,
    ) -> BoxFuture<'a, Option<BrowserRunInfo>> {
        Box::pin(BrowserManager::current_run_info(&self.0, session_id))
    }

    fn next_step<'a>(&'a self, session_id: &'a SessionId) -> BoxFuture<'a, (String, u64)> {
        Box::pin(BrowserManager::next_step(&self.0, session_id))
    }

    fn open_url<'a>(
        &'a self,
        session_id: &'a SessionId,
        url: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>> {
        Box::pin(BrowserManager::open_url(&self.0, session_id, url, cancel))
    }

    fn snapshot<'a>(
        &'a self,
        session_id: &'a SessionId,
        max_chars: Option<usize>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SnapshotResult, BrowserError>> {
        Box::pin(BrowserManager::snapshot(
            &self.0, session_id, max_chars, cancel,
        ))
    }

    fn extract_search_results<'a>(
        &'a self,
        session_id: &'a SessionId,
        max_results: usize,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<BrowserSearchItem>, BrowserError>> {
        Box::pin(BrowserManager::extract_search_results(
            &self.0,
            session_id,
            max_results,
            cancel,
        ))
    }

    fn classify_ref<'a>(
        &'a self,
        session_id: &'a SessionId,
        element_ref: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(i64, BrowserTargetFacts), BrowserError>> {
        Box::pin(BrowserManager::classify_ref(
            &self.0,
            session_id,
            element_ref,
            cancel,
        ))
    }

    fn classify_active<'a>(
        &'a self,
        session_id: &'a SessionId,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<BrowserTargetFacts, BrowserError>> {
        Box::pin(BrowserManager::classify_active(&self.0, session_id, cancel))
    }

    fn click<'a>(
        &'a self,
        session_id: &'a SessionId,
        element_ref: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>> {
        Box::pin(BrowserManager::click(
            &self.0,
            session_id,
            element_ref,
            cancel,
        ))
    }

    fn type_text<'a>(
        &'a self,
        session_id: &'a SessionId,
        element_ref: &'a str,
        text: &'a str,
        submit: bool,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>> {
        Box::pin(BrowserManager::type_text(
            &self.0,
            session_id,
            element_ref,
            text,
            submit,
            cancel,
        ))
    }

    fn press_key<'a>(
        &'a self,
        session_id: &'a SessionId,
        key: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>> {
        Box::pin(BrowserManager::press_key(&self.0, session_id, key, cancel))
    }

    fn select<'a>(
        &'a self,
        session_id: &'a SessionId,
        element_ref: &'a str,
        value: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>> {
        Box::pin(BrowserManager::select(
            &self.0,
            session_id,
            element_ref,
            value,
            cancel,
        ))
    }

    fn scroll<'a>(
        &'a self,
        session_id: &'a SessionId,
        up: bool,
        amount: u64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>> {
        Box::pin(BrowserManager::scroll(
            &self.0, session_id, up, amount, cancel,
        ))
    }

    fn back<'a>(
        &'a self,
        session_id: &'a SessionId,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ActionPageResult, BrowserError>> {
        Box::pin(BrowserManager::back(&self.0, session_id, cancel))
    }

    fn screenshot<'a>(
        &'a self,
        session_id: &'a SessionId,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ScreenshotResult, BrowserError>> {
        Box::pin(BrowserManager::screenshot(&self.0, session_id, cancel))
    }

    fn tabs<'a>(
        &'a self,
        session_id: &'a SessionId,
        command: TabCommand,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<TabsResult, BrowserError>> {
        Box::pin(BrowserManager::tabs(&self.0, session_id, command, cancel))
    }

    fn complete_approved_download<'a>(
        &'a self,
        session_id: &'a SessionId,
        downloads_dir: &'a Path,
        retrigger: DownloadRetrigger,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<CompletedDownload, BrowserError>> {
        Box::pin(BrowserManager::complete_approved_download(
            &self.0,
            session_id,
            downloads_dir,
            retrigger,
            cancel,
        ))
    }

    fn shutdown<'a>(&'a self) -> BoxFuture<'a, ()> {
        Box::pin(BrowserManager::shutdown(&self.0))
    }

    fn open_research_tab(
        &self,
        guard: RequestGuard,
    ) -> BoxFuture<'_, Result<Box<dyn ResearchTab>, BrowserError>> {
        Box::pin(async move {
            let tab = BrowserManager::open_research_tab(&self.0, guard).await?;
            Ok(Box::new(tab) as Box<dyn ResearchTab>)
        })
    }
}
