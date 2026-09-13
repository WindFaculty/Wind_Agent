//! Context adapter over the existing context engine and instruction set.

use wind_agent::ports::context_port::{BuiltContextView, ContextPort, ContextRequest};
use wind_agent::ContextStrategy;
use wind_context_core::{
    build_context, ContextBuildRequest, ContextLimits, HistoryMessage, TruncationStrategy,
};
use wind_domain::{ErrorCode, RuntimeError};
use wind_instruction_runtime::{InstructionScope, InstructionSet};

pub struct ContextCorePort;

impl ContextPort for ContextCorePort {
    fn build(&self, request: ContextRequest) -> Result<BuiltContextView, RuntimeError> {
        let mut instructions = InstructionSet::new();
        instructions
            .push(
                InstructionScope::Product,
                &request.product_instruction,
                None,
            )
            .map_err(invalid_command)?;
        if let Some(workspace) = &request.workspace_instruction {
            instructions
                .push(InstructionScope::Workspace, workspace, None)
                .map_err(invalid_command)?;
        }
        let history = request
            .history
            .into_iter()
            .map(|message| HistoryMessage {
                role: message.role,
                blocks: message.blocks,
            })
            .collect();
        let built = build_context(ContextBuildRequest {
            instructions,
            history,
            current_input: request.current_input,
            limits: ContextLimits {
                context_limit: request.limits.context_limit,
                reserved_output_tokens: request.limits.reserved_output_tokens,
                safety_reserve_tokens: request.limits.safety_reserve_tokens,
                max_input_tokens: request.limits.max_input_tokens,
            },
            strategy: match request.strategy {
                ContextStrategy::Reject => TruncationStrategy::Reject,
                ContextStrategy::DropOldestHistory => TruncationStrategy::DropOldestHistory,
            },
        })
        .map_err(invalid_command)?;
        Ok(BuiltContextView {
            messages: built.messages,
            estimated_input_tokens: built.estimated_input_tokens,
            dropped_history: built.dropped_history,
        })
    }
}

fn invalid_command(error: impl std::fmt::Display) -> RuntimeError {
    RuntimeError::new(ErrorCode::InvalidCommand, error.to_string(), "corr_agent")
}
