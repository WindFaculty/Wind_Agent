//! Event transport adapter: publishes committed agent event pointers on the
//! in-process bus, converting between the agent-owned and runtime pointer
//! shapes.

use std::sync::Arc;
use wind_agent::{EventPointer as AgentEventPointer, EventPublisher};
use wind_platform::messaging::{EventBus, EventPointer};

pub struct EventBusPublisher {
    bus: Arc<EventBus>,
}

impl EventBusPublisher {
    pub fn new(bus: Arc<EventBus>) -> Self {
        Self { bus }
    }
}

impl EventPublisher for EventBusPublisher {
    fn publish(&self, pointers: &[AgentEventPointer]) {
        let converted: Vec<EventPointer> = pointers.iter().map(to_event_pointer).collect();
        self.bus.publish(&converted);
    }
}

pub fn to_event_pointer(pointer: &AgentEventPointer) -> EventPointer {
    EventPointer {
        event_id: pointer.event_id.clone(),
        session_id: pointer.session_id.clone(),
        sequence: pointer.sequence,
    }
}

pub fn from_event_pointer(pointer: &EventPointer) -> AgentEventPointer {
    AgentEventPointer {
        event_id: pointer.event_id.clone(),
        session_id: pointer.session_id.clone(),
        sequence: pointer.sequence,
    }
}
