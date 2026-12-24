//! What a client asks the graph. Every question but the state first waits for
//! the changes made before it.

use std::collections::HashSet;

use windagent_code_api::{
    CodegraphFlowParams, CodegraphFlowResult, CodegraphImpactParams, CodegraphImpactResult,
    CodegraphInspectParams, CodegraphInspectResult, CodegraphMapParams, CodegraphMapResult,
    CodegraphNeighborsParams, CodegraphNeighborsResult, CodegraphSearchParams,
    CodegraphSearchResult, CodegraphStatusResult, GraphNodeRef,
};
use windagent_codegraph::query::{self, QueryError};
use windagent_types::SafeU64;

use super::{CodegraphService, handler_node, observed};
use crate::host::WorkspaceRef;

fn safe(value: u64) -> SafeU64 {
    SafeU64::saturating(value)
}

impl CodegraphService {
    /// Never waits for indexing: progress is published as it happens.
    pub fn status(&self, workspace: &WorkspaceRef) -> CodegraphStatusResult {
        let view = self.index(workspace).view();
        CodegraphStatusResult {
            state: view.state,
            snapshot: safe(view.snapshot),
            languages: view.graph.stats.clone(),
            edges: safe(view.graph.edges.len() as u64),
            skipped: view.skipped.as_ref().clone(),
            skipped_total: safe(view.skipped_total),
            last_index_ms: safe(view.last_index_ms),
            semantic: view.semantic,
            semantic_files: safe(view.semantic_files),
            // Traces are recorded by the host, which fills this in.
            trace_enabled: false,
            message: view.message,
        }
    }

    pub async fn map(
        &self,
        workspace: &WorkspaceRef,
        params: &CodegraphMapParams,
    ) -> Result<CodegraphMapResult, QueryError> {
        let view = self.index(workspace).sync().await;
        query::map(&view.graph, safe(view.snapshot), params)
    }

    pub async fn search(
        &self,
        workspace: &WorkspaceRef,
        params: &CodegraphSearchParams,
    ) -> Result<CodegraphSearchResult, QueryError> {
        let view = self.index(workspace).sync().await;
        query::search(&view.graph, safe(view.snapshot), params)
    }

    pub async fn inspect(
        &self,
        workspace: &WorkspaceRef,
        params: &CodegraphInspectParams,
        traced: &[String],
    ) -> Result<CodegraphInspectResult, QueryError> {
        let view = self.index(workspace).sync().await;
        let observed = observed(&view.graph, traced);
        query::inspect(&view.graph, safe(view.snapshot), params, &observed)
    }

    pub async fn neighbors(
        &self,
        workspace: &WorkspaceRef,
        params: &CodegraphNeighborsParams,
        traced: &[String],
    ) -> Result<CodegraphNeighborsResult, QueryError> {
        let view = self.index(workspace).sync().await;
        let observed = observed(&view.graph, traced);
        query::neighbors(&view.graph, safe(view.snapshot), params, &observed)
    }

    pub async fn flow(
        &self,
        workspace: &WorkspaceRef,
        params: &CodegraphFlowParams,
        traced: &[String],
    ) -> Result<CodegraphFlowResult, QueryError> {
        let view = self.index(workspace).sync().await;
        let observed = observed(&view.graph, traced);
        query::flow(&view.graph, safe(view.snapshot), params, &observed)
    }

    /// The impact of the named targets; without any, of the uncommitted changes
    /// the graph knows.
    pub async fn impact(
        &self,
        workspace: &WorkspaceRef,
        mut params: CodegraphImpactParams,
    ) -> Result<CodegraphImpactResult, QueryError> {
        if params.targets.is_empty() {
            let changed = self.host.uncommitted_files(workspace).await;
            let view = self.index(workspace).sync().await;
            let indexed: HashSet<&str> = view.graph.files.iter().map(|f| f.path.as_str()).collect();
            params.targets = changed
                .into_iter()
                .filter(|path| indexed.contains(path.as_str()))
                .collect();
            return query::impact(&view.graph, safe(view.snapshot), &params);
        }
        let view = self.index(workspace).sync().await;
        query::impact(&view.graph, safe(view.snapshot), &params)
    }

    /// The code that answers each RPC method.
    pub async fn handlers(
        &self,
        workspace: &WorkspaceRef,
        methods: &[String],
    ) -> Vec<Option<GraphNodeRef>> {
        let view = self.index(workspace).sync().await;
        methods
            .iter()
            .map(|method| handler_node(&view.graph, method))
            .collect()
    }
}
