use std::{
    io::{Read, Write},
    process::{Command, Stdio},
};
use windagent_protocol::{
    Handshake, JSON_RPC, Method, PROBE_VERSION, PROTOCOL_VERSION, ProbeHealth, ProbeStatus,
    Request, Response,
};

#[test]
fn packaged_probe_contract_and_shutdown() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_windagent-runtime-host"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    let mut exchange = |id, method| {
        let body = serde_json::to_vec(&Request {
            jsonrpc: JSON_RPC.into(),
            id,
            method,
            params: None,
        })
        .unwrap();
        input.write_all(&(body.len() as u32).to_le_bytes()).unwrap();
        input.write_all(&body).unwrap();
        input.flush().unwrap();
        let mut header = [0; 4];
        output.read_exact(&mut header).unwrap();
        let size = u32::from_le_bytes(header) as usize;
        assert!((1..=windagent_protocol::MAX_FRAME_BYTES).contains(&size));
        let mut response = vec![0; size];
        output.read_exact(&mut response).unwrap();
        response
    };
    let handshake: Response<Handshake> =
        serde_json::from_slice(&exchange(1, Method::Handshake)).unwrap();
    let health: Response<ProbeHealth> =
        serde_json::from_slice(&exchange(2, Method::Health)).unwrap();
    let shutdown: Response<ProbeHealth> =
        serde_json::from_slice(&exchange(3, Method::Shutdown)).unwrap();
    assert_eq!(handshake.id, 1);
    assert_eq!(handshake.jsonrpc, JSON_RPC);
    assert_eq!(handshake.result.protocol_version, PROTOCOL_VERSION);
    assert_eq!(handshake.result.probe_version, PROBE_VERSION);
    assert_eq!((health.id, health.result.status), (2, ProbeStatus::Ready));
    assert_eq!(
        (shutdown.id, shutdown.result.status),
        (3, ProbeStatus::Stopped)
    );
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn probe_exits_on_parent_pipe_eof() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_windagent-runtime-host"))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
}
