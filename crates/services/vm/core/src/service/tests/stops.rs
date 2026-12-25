use super::*;

#[test]
fn machine_stops_from_inside_the_host_are_remembered() {
    let tmp = tempfile::tempdir().expect("temp");
    let root = VmRoot::new(tmp.path().join("vm-data"));
    let service = VmService::new(root.clone());
    service.note_intentional_stop("s1");
    assert!(!service.take_intentional_stop("other"));
    assert!(service.take_intentional_stop("s1"));
    assert!(!service.take_intentional_stop("s1"));
    service.note_intentional_stop("s2");
    service.clear_intentional_stop("s2");
    assert!(!service.take_intentional_stop("s2"));
    let agent = crate::shared::AgentVmService::new(root);
    agent.note_intentional_stop("shared");
    assert!(agent.take_intentional_stop("shared"));
    assert!(!agent.take_intentional_stop("shared"));
}
