//! `vm/*` and `agent_vm/*` for v3 clients: each method is one operation of
//! [`crate::vm::ops`].

use windagent_protocol::v3::{
    AGENT_VM_BUILD_TEMPLATE, AGENT_VM_CLEANUP, AGENT_VM_RESIZE_DISK, AGENT_VM_SET_RESOURCES,
    AGENT_VM_START, AGENT_VM_STATUS, AGENT_VM_STOP, VM_CHANGES, VM_CONSOLE, VM_DELETE, VM_DIFF,
    VM_DISPLAY_CLOSE, VM_DISPLAY_LEASE, VM_DISPLAY_OPEN, VM_DISPLAY_STATUS, VM_DISPLAY_TICKET,
    VM_EXEC_CANCEL, VM_EXEC_FORGET, VM_EXEC_LIST, VM_EXEC_OUTPUT, VM_EXEC_STDIN, VM_EXPORT,
    VM_GUI_TEMPLATE, VM_IMPORT, VM_KILL, VM_LIST, VM_LOG, VM_ORPHANS, VM_PROCESSES, VM_RESIZE,
    VM_RESOLVE_CONFLICT, VM_RESOURCES, VM_RESOURCES_SET, VM_SET_NETWORK, VM_STATUS, VM_STOP,
    VM_SYNC_LOG, VM_TERMINAL_CLOSE, VM_TERMINAL_OPEN, VM_TERMINAL_READ, VM_TERMINAL_RESIZE,
    VM_TERMINAL_WRITE,
};

use super::typed;
use crate::rpc::Router;
use crate::vm::ops::{display, exec, machine, shared, sync, upkeep};

pub(crate) fn register(router: &mut Router) {
    typed!(router, VM_STATUS, "vm", machine::status);
    typed!(router, VM_STOP, "vm", machine::stop);
    typed!(router, VM_KILL, "vm", machine::kill);
    typed!(router, VM_RESIZE, "vm", machine::resize);
    typed!(router, VM_RESOURCES, "vm", machine::resources);
    typed!(router, VM_RESOURCES_SET, "vm", machine::resources_set);
    typed!(router, VM_SET_NETWORK, "vm", machine::set_network);
    typed!(router, VM_IMPORT, "vm", machine::import);
    typed!(router, VM_EXPORT, "vm", machine::export);
    typed!(router, VM_DELETE, "vm", machine::delete);
    typed!(router, VM_LOG, "vm", machine::log);
    typed!(router, VM_RESOLVE_CONFLICT, "vm", machine::resolve_conflict);
    typed!(router, VM_LIST, "vm", machine::list);
    typed!(router, VM_DISPLAY_OPEN, "vm", display::display_open);
    typed!(router, VM_DISPLAY_CLOSE, "vm", display::display_close);
    typed!(router, VM_DISPLAY_STATUS, "vm", display::display_status);
    typed!(router, VM_DISPLAY_TICKET, "vm", display::display_ticket);
    typed!(router, VM_DISPLAY_LEASE, "vm", display::display_lease);
    typed!(router, VM_EXEC_LIST, "vm", exec::exec_list);
    typed!(router, VM_EXEC_CANCEL, "vm", exec::exec_cancel);
    typed!(router, VM_EXEC_STDIN, "vm", exec::exec_stdin);
    typed!(router, VM_EXEC_OUTPUT, "vm", exec::exec_output);
    typed!(router, VM_EXEC_FORGET, "vm", exec::exec_forget);
    typed!(router, VM_TERMINAL_OPEN, "vm", exec::terminal_open);
    typed!(router, VM_TERMINAL_READ, "vm", exec::terminal_read);
    typed!(router, VM_TERMINAL_WRITE, "vm", exec::terminal_write);
    typed!(router, VM_TERMINAL_RESIZE, "vm", exec::terminal_resize);
    typed!(router, VM_TERMINAL_CLOSE, "vm", exec::terminal_close);
    typed!(router, VM_PROCESSES, "vm", exec::processes);
    typed!(router, VM_CONSOLE, "vm", exec::console);
    typed!(router, VM_ORPHANS, "vm", upkeep::orphans);
    typed!(router, VM_GUI_TEMPLATE, "vm", upkeep::gui_template);
    typed!(router, VM_CHANGES, "vm", sync::changes);
    typed!(router, VM_DIFF, "vm", sync::diff);
    typed!(router, VM_SYNC_LOG, "vm", sync::sync_log);
    typed!(router, AGENT_VM_STATUS, "vm", shared::status);
    typed!(router, AGENT_VM_START, "vm", shared::start);
    typed!(router, AGENT_VM_STOP, "vm", shared::stop);
    typed!(router, AGENT_VM_SET_RESOURCES, "vm", shared::set_resources);
    typed!(router, AGENT_VM_RESIZE_DISK, "vm", shared::resize_disk);
    typed!(
        router,
        AGENT_VM_BUILD_TEMPLATE,
        "vm",
        shared::build_template
    );
    typed!(router, AGENT_VM_CLEANUP, "vm", shared::cleanup);
}
