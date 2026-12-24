use std::{
    io::{Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
};
use windagent_protocol::{
    Handshake, JSON_RPC, Method, PROBE_VERSION, PROTOCOL_VERSION, ProbeHealth, ProbeStatus,
    Request, Response,
};

fn host(profile_root: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_windagent-runtime-host"))
        .arg("--profile-root")
        .arg(profile_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

fn write_frame(input: &mut impl Write, body: &[u8]) {
    input.write_all(&(body.len() as u32).to_le_bytes()).unwrap();
    input.write_all(body).unwrap();
    input.flush().unwrap();
}

fn read_frame(output: &mut impl Read) -> Vec<u8> {
    let mut header = [0; 4];
    output.read_exact(&mut header).unwrap();
    let mut body = vec![0; u32::from_le_bytes(header) as usize];
    output.read_exact(&mut body).unwrap();
    body
}

#[test]
fn packaged_probe_contract_and_shutdown() {
    let profile = tempfile::tempdir().unwrap();
    let mut child = host(profile.path());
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
        write_frame(&mut input, &body);
        let response = read_frame(&mut output);
        assert!((1..=windagent_protocol::MAX_FRAME_BYTES).contains(&response.len()));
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
    let profile = tempfile::tempdir().unwrap();
    let mut child = host(profile.path());
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
}

#[test]
fn one_host_per_profile() {
    let hello = br#"{"jsonrpc":"2.0","id":7,"method":"system.handshake","params":{"api_version":4,"client":{"name":"test","version":"0"}}}"#;
    let profile = tempfile::tempdir().unwrap();
    let mut first = host(profile.path());
    write_frame(first.stdin.as_mut().unwrap(), hello);
    let answer: serde_json::Value =
        serde_json::from_slice(&read_frame(first.stdout.as_mut().unwrap())).unwrap();
    assert_eq!(answer["result"]["api_version"], 4, "{answer}");

    // The second host gives up and says why; the first one is not disturbed.
    let mut second = host(profile.path());
    write_frame(second.stdin.as_mut().unwrap(), hello);
    let answer: serde_json::Value =
        serde_json::from_slice(&read_frame(second.stdout.as_mut().unwrap())).unwrap();
    assert_eq!(answer["id"], 7);
    assert_eq!(answer["error"]["data"]["code"], "invalid_state", "{answer}");
    assert!(!second.wait().unwrap().success());

    // A host that starts while the previous one stops gets the profile.
    let mut third = host(profile.path());
    write_frame(third.stdin.as_mut().unwrap(), hello);
    drop(first.stdin.take());
    assert!(first.wait().unwrap().success());
    let answer: serde_json::Value =
        serde_json::from_slice(&read_frame(third.stdout.as_mut().unwrap())).unwrap();
    assert_eq!(answer["result"]["api_version"], 4, "{answer}");
    drop(third.stdin.take());
    assert!(third.wait().unwrap().success());
}
