//! Durable history rendering into model messages, and the P16 semantic units
//! that compaction operates on.

mod message;
mod unit;

pub(crate) use message::block_tokens;
pub use message::HistoryMessage;
pub use unit::{
    drop_oldest_units, units_from_history, units_from_windowed_history, ContextUnit,
    RuntimeObservation, ToolCallUnit, ToolExchange, ToolResultUnit, UnitError, VerificationObservation,
    WindowedUnits,
};
