//! Production feature routes owned by the runtime control service.

use super::RuntimeControl;
use crate::control::contract::malformed;
use serde_json::Value;
use std::sync::Arc;
use wind_adapters::film::{EditBackend, FilmStudio, RenderEngineProbe};
use wind_kernel::{RuntimeError, SystemClock};
use wind_protocol::control::{ControlMethod, ControlRequest};

impl RuntimeControl {
    /// Replace the Shooting surface's engine probe (tests and alternate
    /// compositions). Rebuild the Director with the shared FilmStudio facade.
    pub fn with_render_engine(mut self, render_engine: Arc<dyn RenderEngineProbe>) -> Self {
        let editor = self.films.edit_backend();
        let films = Arc::new(
            FilmStudio::with_render_engine(
                Arc::clone(&self.runtime.core.storage),
                Arc::new(SystemClock),
                render_engine,
            )
            .with_edit_backend(editor),
        );
        self.director = crate::composition::film_director::FilmDirector::new(
            Arc::clone(&self.runtime),
            Arc::clone(&films),
            self.workspace_root.clone(),
        );
        self.films = films;
        self
    }

    /// Replace the Edit surface's Resolve lane runner while retaining the
    /// current Shooting probe and rebuilding the shared FilmStudio facade.
    pub fn with_film_edit_backend(mut self, backend: Arc<dyn EditBackend>) -> Self {
        let render_engine = self.films.render_engine_probe();
        let films = Arc::new(
            FilmStudio::with_render_engine(
                Arc::clone(&self.runtime.core.storage),
                Arc::new(SystemClock),
                render_engine,
            )
            .with_edit_backend(backend),
        );
        self.director = crate::composition::film_director::FilmDirector::new(
            Arc::clone(&self.runtime),
            Arc::clone(&films),
            self.workspace_root.clone(),
        );
        self.films = films;
        self
    }

    pub(super) fn dispatch_production(
        &self,
        request: &ControlRequest,
    ) -> Result<Value, RuntimeError> {
        match request.method {
            ControlMethod::FilmProjectsList
            | ControlMethod::FilmProjectCreate
            | ControlMethod::FilmProjectGet
            | ControlMethod::FilmPipelineGet
            | ControlMethod::FilmPipelineUpdate
            | ControlMethod::FilmStageGet
            | ControlMethod::FilmStoryGet
            | ControlMethod::FilmStorySave
            | ControlMethod::FilmScriptGet
            | ControlMethod::FilmScriptSave
            | ControlMethod::FilmStoryboardList
            | ControlMethod::FilmCharactersList
            | ControlMethod::FilmScenesList
            | ControlMethod::FilmShotsList
            | ControlMethod::FilmShootingGet
            | ControlMethod::FilmShootingRender
            | ControlMethod::FilmEditGet
            | ControlMethod::FilmEditSubmit
            | ControlMethod::FilmReviewGet
            | ControlMethod::FilmArtifactsList => crate::control::film::dispatch(
                &self.runtime,
                &self.films,
                &self.director,
                &self.workspace_root,
                self.generation,
                request,
            ),
            ControlMethod::FilmArtifactAttach => crate::control::film::attach(&self.films, request),
            ControlMethod::ProjectsOutputsList
            | ControlMethod::ProjectsOutputGet
            | ControlMethod::ProjectsOpenFolder
            | ControlMethod::ProjectsExport => {
                crate::control::projects::dispatch(&self.outputs, request)
            }
            ControlMethod::RecordingStart
            | ControlMethod::RecordingPause
            | ControlMethod::RecordingResume
            | ControlMethod::RecordingStop
            | ControlMethod::RecordingStatus
            | ControlMethod::RecordingExport => {
                crate::control::recording::dispatch(&self.runtime, self.generation, request)
            }
            _ => Err(malformed(
                request,
                "handler::dispatch_production only serves production methods",
            )),
        }
    }
}
