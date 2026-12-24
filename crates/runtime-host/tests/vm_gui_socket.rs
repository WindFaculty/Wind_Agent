//! Agent GUI tool and VM GUI session must agree on the cua-driver socket path.

#[test]
fn duong_dan_socket_cua_driver_khop_giua_agent_va_vm() {
    assert_eq!(
        windagent_agent::tools::gui::GUI_DRIVER_SOCKET,
        windagent_vm::gui_session::CUA_DRIVER_SOCKET
    );
}
