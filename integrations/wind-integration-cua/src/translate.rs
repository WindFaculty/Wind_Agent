//! Exact Windows target translation. Cua reports PID and HWND but does not
//! prove Wind's process generation or workspace binding; the trusted host must.

use serde_json::{json, Value};
use wind_integration_desktop::bridge::AppIdentity;

use crate::{CuaClient, CuaError, DriverOperation, DriverTransport};

/// Host-owned proof of the process generation and workspace at action time.
pub trait TargetProof {
    fn verify(&self, expected: &AppIdentity) -> Result<(), CuaError>;
}

/// Reconcile a Cua list_windows result with an already bound Wind target.
/// Titles, z order, and foreground state never select a substitute window.
pub fn bind_exact_window<T: DriverTransport, P: TargetProof>(
    client: &CuaClient<T>,
    expected: &AppIdentity,
    proof: &P,
) -> Result<u64, CuaError> {
    proof.verify(expected)?;
    let windows = client.call_structured(
        DriverOperation::ListWindows,
        json!({"pid": expected.process_id}),
    )?;
    let records = windows
        .get("windows")
        .and_then(Value::as_array)
        .ok_or_else(|| CuaError::Protocol("list_windows has no windows array".into()))?;
    let expected_handle = parse_handle(&Value::String(expected.window_handle.clone()))?;
    let mut matches = 0;
    for record in records {
        let pid = record.get("pid").and_then(Value::as_u64);
        let handle = record.get("window_id").map(parse_handle).transpose()?;
        if pid == Some(u64::from(expected.process_id)) && handle == Some(expected_handle) {
            matches += 1;
        }
    }
    match matches {
        1 => {
            proof.verify(expected)?;
            Ok(expected_handle)
        }
        0 => Err(CuaError::TargetChanged),
        _ => Err(CuaError::TargetAmbiguous),
    }
}

/// UIA element action only. A caller must obtain the element index from an
/// exact-window observation and verify the changed state afterward.
pub fn click_bound_element<T: DriverTransport, P: TargetProof>(
    client: &CuaClient<T>,
    expected: &AppIdentity,
    proof: &P,
    element_index: u32,
) -> Result<Value, CuaError> {
    let window_id = bind_exact_window(client, expected, proof)?;
    client.call_structured(
        DriverOperation::Click,
        json!({"pid": expected.process_id, "window_id": window_id, "element_index": element_index}),
    )
}

fn parse_handle(value: &Value) -> Result<u64, CuaError> {
    if let Some(number) = value.as_u64() {
        return Ok(number);
    }
    let text = value
        .as_str()
        .ok_or_else(|| CuaError::Protocol("window_id must be an integer or hex string".into()))?;
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
    } else {
        text.parse()
    }
    .map_err(|_| CuaError::Protocol("invalid window_id".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DaemonRequest, DaemonResponse, DriverTransport};
    use std::collections::VecDeque;
    use std::sync::Mutex;

    struct Fake {
        responses: Mutex<VecDeque<DaemonResponse>>,
        requests: Mutex<Vec<DaemonRequest>>,
    }
    impl DriverTransport for Fake {
        fn exchange(&self, request: &DaemonRequest) -> Result<DaemonResponse, CuaError> {
            self.requests.lock().unwrap().push(request.clone());
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| CuaError::Protocol("missing fake response".into()))
        }
    }
    struct Proof(bool);
    impl TargetProof for Proof {
        fn verify(&self, _: &AppIdentity) -> Result<(), CuaError> {
            if self.0 {
                Ok(())
            } else {
                Err(CuaError::TargetChanged)
            }
        }
    }
    fn target() -> AppIdentity {
        AppIdentity {
            process_id: 42,
            process_generation: 7,
            window_handle: "0xabc".into(),
            workspace: "ws".into(),
        }
    }
    fn client(windows: Value) -> CuaClient<Fake> {
        let response = |result| DaemonResponse {
            ok: true,
            result: Some(result),
            error: None,
            exit_code: None,
        };
        let transport = Fake { responses: Mutex::new(vec![
            response(json!({"driver_version":"0.28.2","contract_version":"0.8.0","tools_list_schema_version":"1","capability_version":"1","mcp_protocol_version":"2025-06-18","pid":1,"embedded":false})),
            response(json!({"isError":false,"structuredContent":{"windows":windows}})),
        ].into()), requests: Mutex::new(Vec::new()) };
        CuaClient::connect(transport, "task_1").unwrap()
    }
    #[test]
    fn exact_window_binds_with_host_proof() {
        let client = client(
            json!([{"pid":42,"window_id":2748,"title":"same"},{"pid":43,"window_id":2748,"title":"same"}]),
        );
        assert_eq!(
            bind_exact_window(&client, &target(), &Proof(true)),
            Ok(2748)
        );
    }
    #[test]
    fn changed_or_ambiguous_window_is_refused() {
        assert_eq!(
            bind_exact_window(&client(json!([])), &target(), &Proof(true)),
            Err(CuaError::TargetChanged)
        );
        assert_eq!(
            bind_exact_window(
                &client(json!([{"pid":42,"window_id":2748},{"pid":42,"window_id":"0xabc"}])),
                &target(),
                &Proof(true)
            ),
            Err(CuaError::TargetAmbiguous)
        );
    }
    #[test]
    fn host_proof_failure_precedes_driver_call() {
        let client = client(json!([{"pid":42,"window_id":2748}]));
        assert_eq!(
            bind_exact_window(&client, &target(), &Proof(false)),
            Err(CuaError::TargetChanged)
        );
        assert_eq!(client.transport.requests.lock().unwrap().len(), 1);
    }
}
