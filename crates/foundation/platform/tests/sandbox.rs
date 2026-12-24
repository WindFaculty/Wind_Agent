#![cfg(windows)]

mod common;

use std::{
    ffi::c_void,
    io::Read,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr,
    sync::{Arc, Barrier},
    thread,
    time::{Duration, Instant},
};

use common::TempDir;
use serde_json::Value;
use windagent_platform::{
    job::{self, ChildPipes, CommandSpec, Job, JobLimits},
    sandbox::{self, SandboxGrant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, LocalFree},
    Security::{
        ACL,
        Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertStringSidToSidW,
            EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, REVOKE_ACCESS,
            SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_UNKNOWN, TRUSTEE_W,
        },
        CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE, PSID,
    },
    Storage::FileSystem::FILE_ALL_ACCESS,
    System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
    },
};

fn sandbox_limits() -> JobLimits {
    JobLimits {
        kill_on_close: true,
        active_process_limit: Some(sandbox::ACTIVE_PROCESS_LIMIT),
        job_memory_limit_bytes: Some(4 * 1024 * 1024 * 1024),
        ui_restrictions: true,
        ..JobLimits::default()
    }
}

fn cmd() -> PathBuf {
    std::env::var_os("COMSPEC")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\cmd.exe"))
}

fn read_all(mut file: std::fs::File) -> String {
    let mut text = String::new();
    let _ = file.read_to_string(&mut text);
    text
}

fn wait_for_exit(child: &mut ChildPipes) -> Option<u32> {
    for _ in 0..600 {
        match child.try_wait().expect("try_wait") {
            Some(code) => return Some(code),
            None => thread::sleep(Duration::from_millis(10)),
        }
    }
    None
}

fn wide(value: &std::ffi::OsStr) -> Vec<u16> {
    value.encode_wide().chain(std::iter::once(0)).collect()
}

fn sddl(path: &Path) -> String {
    let path = wide(path.as_os_str());
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut descriptor: PSID = ptr::null_mut();
    // SAFETY: `path` is NUL-terminated; the out pointers are valid and the
    // returned descriptor is freed below.
    let status = unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            1,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut dacl,
            ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    assert_eq!(status, ERROR_SUCCESS, "GetNamedSecurityInfoW");
    let mut text: *mut u16 = ptr::null_mut();
    // SAFETY: `descriptor` is a valid security descriptor; `text` is freed below.
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            1,
            DACL_SECURITY_INFORMATION,
            &raw mut text,
            ptr::null_mut(),
        )
    };
    assert_ne!(
        ok, 0,
        "ConvertSecurityDescriptorToStringSecurityDescriptorW"
    );
    let mut len = 0usize;
    // SAFETY: `text` points to a NUL-terminated string.
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: the length above was measured within the allocation.
    let value = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    // SAFETY: both allocations came from Win32 and are no longer used.
    unsafe {
        LocalFree(text.cast::<c_void>());
        LocalFree(descriptor.cast::<c_void>());
    }
    value
}

/// SDDL DACL without the `AI` (SE_DACL_AUTO_INHERITED) control flag. Writing
/// a DACL via `SetNamedSecurityInfoW` makes Windows recompute inherited ACEs
/// and record the DACL as auto-inherited; the ACEs and protection stay equal.
fn dacl_without_auto_inherited(sddl: &str) -> String {
    let Some((head, rest)) = sddl.split_once(':') else {
        return sddl.to_string();
    };
    let flags_end = rest.find('(').unwrap_or(rest.len());
    let (flags, aces) = rest.split_at(flags_end);
    let flags: String = flags
        .as_bytes()
        .chunks(2)
        .filter(|code| *code != b"AI")
        .flat_map(|code| code.iter().copied())
        .map(char::from)
        .collect();
    format!("{head}:{flags}{aces}")
}

/// Apply or remove one ACE from `path`, the same way the old per-run grant did.
fn change_ace(path: &Path, sid_text: &str, mode: i32) {
    let sid_text = wide(std::ffi::OsStr::new(sid_text));
    let mut sid: PSID = ptr::null_mut();
    // SAFETY: `sid_text` is NUL-terminated and `sid` is a valid out pointer.
    assert_ne!(
        unsafe { ConvertStringSidToSidW(sid_text.as_ptr(), &raw mut sid) },
        0
    );
    let path = wide(path.as_os_str());
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut descriptor: PSID = ptr::null_mut();
    // SAFETY: `path` is NUL-terminated; the out pointers are valid.
    let status = unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            1,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut dacl,
            ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    assert_eq!(status, ERROR_SUCCESS);
    let access = EXPLICIT_ACCESS_W {
        grfAccessPermissions: if mode == GRANT_ACCESS {
            FILE_ALL_ACCESS
        } else {
            0
        },
        grfAccessMode: mode,
        grfInheritance: if mode == GRANT_ACCESS {
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE
        } else {
            0
        },
        Trustee: TRUSTEE_W {
            pMultipleTrustee: ptr::null_mut(),
            MultipleTrusteeOperation: 0,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_UNKNOWN,
            ptstrName: sid.cast::<u16>(),
        },
    };
    let mut merged: *mut ACL = ptr::null_mut();
    // SAFETY: `access` and the old DACL are valid; `merged` is freed below.
    assert_eq!(
        unsafe { SetEntriesInAclW(1, &raw const access, dacl, &raw mut merged) },
        ERROR_SUCCESS
    );
    // SAFETY: `path` is NUL-terminated and `merged` is an allocated ACL.
    let status = unsafe {
        SetNamedSecurityInfoW(
            path.as_ptr(),
            1,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            merged,
            ptr::null_mut(),
        )
    };
    // SAFETY: all allocations came from Win32 and are no longer used.
    unsafe {
        LocalFree(merged.cast::<c_void>());
        LocalFree(descriptor.cast::<c_void>());
        LocalFree(sid.cast::<c_void>());
    }
    assert_eq!(status, ERROR_SUCCESS);
}

fn prepare(profile: &Path, workspace: &Path, run_id: &str) -> (SandboxGrant, PathBuf) {
    let grant = SandboxGrant::prepare(profile, workspace, run_id).expect("grant");
    let scratch = grant.scratch().to_path_buf();
    (grant, scratch)
}

fn workspaces(profile: &Path) -> Value {
    let path = profile.join("sandbox").join("workspaces.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("workspaces.json"))
        .expect("workspaces json")
}

fn workspace_entries(profile: &Path) -> usize {
    workspaces(profile)
        .get("workspaces")
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

fn populate(directory: &Path, buckets: usize, files_per_bucket: usize) {
    for bucket in 0..buckets {
        let bucket = directory.join(format!("dir{bucket}"));
        std::fs::create_dir_all(&bucket).expect("bucket");
        for file in 0..files_per_bucket {
            std::fs::write(bucket.join(format!("file{file}.txt")), "x").expect("file");
        }
    }
}

#[test]
fn restricted_child_writes_inside_the_grant_but_not_outside() {
    let root = TempDir::with_prefix("sbx-write");
    let workspace = root.path().join("ws");
    let outside = root.path().join("outside");
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&workspace).expect("workspace");
    std::fs::create_dir_all(&outside).expect("outside");
    let existing_file = workspace.join("existing.txt");
    std::fs::write(&existing_file, "before\n").expect("existing file");
    let (grant, scratch) = prepare(&profile, &workspace, "write-run");

    let inside_file = workspace.join("inside.txt");
    let temp_file = scratch.join("temp.txt");
    let outside_file = outside.join("outside.txt");
    let spec = CommandSpec::new(cmd()).raw_args(format!(
        "/d /s /c \"echo edited>> \"{}\" & echo inside> \"{}\" & echo temp> \"{}\" & echo outside> \"{}\"\"",
        existing_file.display(),
        inside_file.display(),
        temp_file.display(),
        outside_file.display()
    ));
    let mut environment: Vec<(std::ffi::OsString, std::ffi::OsString)> =
        std::env::vars_os().collect();
    environment.push(("TEMP".into(), scratch.as_os_str().to_os_string()));
    environment.push(("TMP".into(), scratch.as_os_str().to_os_string()));
    let job = Job::create(sandbox_limits()).expect("job");
    job.set_process_memory_limit(sandbox::PROCESS_MEMORY_LIMIT_BYTES)
        .expect("process memory limit");
    let mut child = sandbox::spawn_restricted_in_job_piped(&spec, &job, &grant, Some(&environment))
        .expect("spawn");
    let stdout = read_all(child.take_stdout().expect("stdout"));
    let stderr = read_all(child.take_stderr().expect("stderr"));
    let code = wait_for_exit(&mut child).expect("child exited");
    assert_ne!(code, 0, "the outside write should fail: {stdout} {stderr}");
    assert!(
        stderr.to_ascii_lowercase().contains("access is denied"),
        "{stderr}"
    );
    assert!(
        inside_file.is_file(),
        "write inside the grant failed: {stdout} {stderr}"
    );
    assert!(
        temp_file.is_file(),
        "write to the inherited scratch failed: {stdout} {stderr}"
    );
    let existing = std::fs::read_to_string(&existing_file).expect("existing file");
    assert!(
        existing.contains("edited"),
        "existing file was not writable: {existing}"
    );
    assert!(!outside_file.exists(), "write outside the grant succeeded");
}

#[test]
fn job_close_kills_the_grandchild_of_a_restricted_run() {
    let root = TempDir::with_prefix("sbx-tree");
    let workspace = root.path().join("ws");
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let (grant, _scratch) = prepare(&profile, &workspace, "tree-run");

    let pid_file = workspace.join("child_pid.txt");
    let mut environment: Vec<(std::ffi::OsString, std::ffi::OsString)> =
        std::env::vars_os().collect();
    environment.push((
        "WINDAGENT_TREE_PID_FILE".into(),
        pid_file.as_os_str().to_os_string(),
    ));
    let exe = std::env::current_exe().expect("current exe");
    let spec = CommandSpec::new(exe).args([
        "--ignored".to_string(),
        "--exact".to_string(),
        "helper_spawn_child".to_string(),
        "--nocapture".to_string(),
    ]);
    let job = Job::create(sandbox_limits()).expect("job");
    job.set_process_memory_limit(sandbox::PROCESS_MEMORY_LIMIT_BYTES)
        .expect("process memory limit");
    let mut child = sandbox::spawn_restricted_in_job_piped(&spec, &job, &grant, Some(&environment))
        .expect("spawn");
    let code = wait_for_exit(&mut child);
    let pid: u32 = std::fs::read_to_string(&pid_file)
        .unwrap_or_default()
        .trim()
        .parse()
        .unwrap_or(0);
    assert_eq!(code, Some(0), "helper failed; pid file: {pid}");
    assert_ne!(pid, 0, "missing child pid file");
    assert!(
        job::is_process_alive(pid),
        "grandchild should still be alive before the job closes"
    );

    drop(job);
    let mut dead = false;
    for _ in 0..200 {
        if !job::is_process_alive(pid) {
            dead = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(dead, "grandchild survived the job close");
}

#[test]
fn first_run_grants_and_warm_runs_only_verify() {
    let root = TempDir::with_prefix("sbx-warm");
    let workspace = root.path().join("ws");
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&workspace).expect("workspace");
    populate(&workspace, 50, 100);

    let started = Instant::now();
    let (grant, _scratch) = prepare(&profile, &workspace, "warm-1");
    let first_total = started.elapsed();
    let first_grant = grant
        .first_grant_ms()
        .expect("first run must apply the ACE");
    let sid = grant.workspace_sid().to_string();
    let profile_sid = grant.profile_sid().to_string();
    assert!(sddl(&workspace).contains(&sid));
    let scratch = profile.join("sandbox").join("scratch");
    let cache = profile.join("sandbox").join("cache");
    assert!(sddl(&scratch).contains(&profile_sid));
    assert!(sddl(&cache).contains(&profile_sid));
    assert_eq!(workspace_entries(&profile), 1);
    assert_eq!(
        workspaces(&profile).get("profile").and_then(Value::as_str),
        Some(profile_sid.as_str())
    );
    drop(grant);

    let started = Instant::now();
    let (grant, _scratch) = prepare(&profile, &workspace, "warm-2");
    let warm = started.elapsed();
    assert_eq!(
        grant.first_grant_ms(),
        None,
        "the warm run re-applied the ACE"
    );
    assert_eq!(workspace_entries(&profile), 1);
    println!(
        "setup 5,000 files: first total = {first_total:?}, first grant = {first_grant} ms, warm = {warm:?}"
    );
    assert!(warm < Duration::from_millis(50), "warm setup took {warm:?}");
}

#[test]
fn a_missing_ace_is_applied_again() {
    let root = TempDir::with_prefix("sbx-heal");
    let workspace = root.path().join("ws");
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let (grant, _scratch) = prepare(&profile, &workspace, "heal-1");
    let sid = grant.workspace_sid().to_string();
    drop(grant);

    change_ace(&workspace, &sid, REVOKE_ACCESS);
    assert!(!sddl(&workspace).contains(&sid), "the ACE was not removed");

    let (grant, _scratch) = prepare(&profile, &workspace, "heal-2");
    assert!(
        grant.first_grant_ms().is_some(),
        "the missing ACE was not re-applied"
    );
    assert!(sddl(&workspace).contains(&sid));
    assert_eq!(workspace_entries(&profile), 1);
}

#[test]
fn crashed_journal_entry_is_healed_on_the_next_run() {
    let root = TempDir::with_prefix("sbx-crash");
    let workspace = root.path().join("ws");
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let canonical = windagent_platform::fs::final_path_display(&workspace).expect("canonical");
    let key = canonical.to_string_lossy().to_lowercase();
    let sid = "S-1-5-21-111-222-333-444";
    std::fs::create_dir_all(profile.join("sandbox")).expect("sandbox dir");
    std::fs::write(
        profile.join("sandbox").join("workspaces.json"),
        format!(
            r#"{{"profile":null,"workspaces":[{{"path":"{}","sid":"{sid}","granted_ms":0}}]}}"#,
            key.replace('\\', "\\\\")
        ),
    )
    .expect("workspaces journal");

    let (grant, _scratch) = prepare(&profile, &workspace, "crash-1");
    assert_eq!(grant.workspace_sid(), sid);
    assert!(
        grant.first_grant_ms().is_some(),
        "the journalled grant was not applied"
    );
    assert!(sddl(&workspace).contains(sid));
    let entry = &workspaces(&profile)["workspaces"][0];
    assert_eq!(entry["sid"], sid);
    assert!(
        entry["granted_ms"].as_u64().unwrap_or(0) > 0,
        "granted_ms was not updated: {entry}"
    );
}

#[test]
fn revoke_workspace_grant_restores_the_original_dacl() {
    let root = TempDir::with_prefix("sbx-acl");
    let workspace = root.path().join("ws");
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&workspace).expect("workspace");
    std::fs::write(workspace.join("existing.txt"), "x").expect("file");
    let before = sddl(&workspace);

    let (grant, _scratch) = prepare(&profile, &workspace, "acl-1");
    let sid = grant.workspace_sid().to_string();
    drop(grant);
    let during = sddl(&workspace);
    assert_ne!(before, during, "the grant did not change the DACL");
    assert!(
        during.contains(&sid),
        "the capability SID is missing from the DACL: {during}"
    );

    sandbox::revoke_workspace_grant(&profile, &workspace).expect("revoke");
    assert_eq!(
        dacl_without_auto_inherited(&before),
        dacl_without_auto_inherited(&sddl(&workspace)),
        "revoke did not restore the DACL"
    );
    assert_eq!(workspace_entries(&profile), 0);
    sandbox::revoke_workspace_grant(&profile, &workspace).expect("second revoke");
}

#[test]
fn revoke_all_grants_removes_workspace_and_profile_aces() {
    let root = TempDir::with_prefix("sbx-revoke-all");
    let first = root.path().join("first");
    let second = root.path().join("second");
    let removed = root.path().join("removed");
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&first).expect("first");
    std::fs::create_dir_all(&second).expect("second");
    std::fs::create_dir_all(&removed).expect("removed");
    let first_before = sddl(&first);
    let second_before = sddl(&second);
    let scratch = profile.join("sandbox").join("scratch");
    let cache = profile.join("sandbox").join("cache");

    let (grant, _scratch) = prepare(&profile, &first, "all-1");
    let profile_sid = grant.profile_sid().to_string();
    drop(grant);
    let (grant, _scratch) = prepare(&profile, &second, "all-2");
    drop(grant);
    let (grant, _scratch) = prepare(&profile, &removed, "all-3");
    drop(grant);
    std::fs::remove_dir_all(&removed).expect("remove workspace");
    assert!(sddl(&scratch).contains(&profile_sid));
    assert!(sddl(&cache).contains(&profile_sid));

    sandbox::revoke_all_grants(&profile).expect("revoke all");
    assert_eq!(
        dacl_without_auto_inherited(&sddl(&first)),
        dacl_without_auto_inherited(&first_before)
    );
    assert_eq!(
        dacl_without_auto_inherited(&sddl(&second)),
        dacl_without_auto_inherited(&second_before)
    );
    assert!(!sddl(&scratch).contains(&profile_sid));
    assert!(!sddl(&cache).contains(&profile_sid));
    assert_eq!(workspace_entries(&profile), 0);
    assert!(
        workspaces(&profile)
            .get("profile")
            .and_then(Value::as_str)
            .is_none(),
        "the profile SID was not cleared"
    );
}

#[test]
fn concurrent_runs_share_one_grant_and_keep_their_own_scratch() {
    let root = TempDir::with_prefix("sbx-concurrent");
    let workspace = root.path().join("ws");
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&workspace).expect("workspace");

    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for run_id in ["concurrent-a", "concurrent-b"] {
        let barrier = Arc::clone(&barrier);
        let workspace = workspace.clone();
        let profile = profile.clone();
        handles.push(thread::spawn(move || {
            barrier.wait();
            let grant = SandboxGrant::prepare(&profile, &workspace, run_id).expect("grant");
            (
                grant.workspace_sid().to_string(),
                grant.first_grant_ms(),
                grant,
            )
        }));
    }
    let (sid_a, applied_a, grant_a) = handles.remove(0).join().expect("join a");
    let (sid_b, applied_b, grant_b) = handles.remove(0).join().expect("join b");
    assert_eq!(sid_a, sid_b);
    assert_eq!(
        usize::from(applied_a.is_some()) + usize::from(applied_b.is_some()),
        1,
        "the workspace grant was applied twice"
    );
    assert_eq!(workspace_entries(&profile), 1);
    let scratch_a = grant_a.scratch().to_path_buf();
    let scratch_b = grant_b.scratch().to_path_buf();
    assert_ne!(scratch_a, scratch_b);
    assert!(scratch_a.is_dir());
    assert!(scratch_b.is_dir());
    let workspace_sddl = sddl(&workspace);
    assert_eq!(
        workspace_sddl.matches(&sid_a).count(),
        1,
        "duplicate ACE: {workspace_sddl}"
    );

    drop(grant_a);
    assert!(!scratch_a.exists());
    assert!(scratch_b.is_dir(), "the other run's scratch was deleted");
    drop(grant_b);
    assert!(!scratch_b.exists());
}

#[test]
fn sweep_dangling_revokes_the_old_per_run_journal_only() {
    let root = TempDir::with_prefix("sbx-sweep");
    let workspace = root.path().join("ws");
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let baseline = sddl(&workspace);

    let (grant, _scratch) = prepare(&profile, &workspace, "sweep-1");
    let persistent_sid = grant.workspace_sid().to_string();
    drop(grant);
    let legacy_sid = "S-1-5-21-555-666-777-888";
    change_ace(&workspace, legacy_sid, GRANT_ACCESS);
    let journal = profile.join("sandbox").join("grants.jsonl");
    let entry = serde_json::json!({
        "sid": legacy_sid,
        "path": workspace.display().to_string(),
        "created_ms": 0,
    });
    std::fs::write(&journal, format!("{entry}\n")).expect("legacy journal");

    let revoked = sandbox::sweep_dangling(&profile).expect("sweep");
    assert_eq!(revoked, 1);
    assert!(!journal.exists(), "sweep left the journal behind");
    assert_eq!(sandbox::sweep_dangling(&profile).expect("second sweep"), 0);
    let after = sddl(&workspace);
    assert!(
        !after.contains(legacy_sid),
        "the legacy ACE survived: {after}"
    );
    assert!(
        after.contains(&persistent_sid),
        "sweep touched the persistent grant: {after}"
    );
    assert_eq!(workspace_entries(&profile), 1);

    sandbox::revoke_workspace_grant(&profile, &workspace).expect("revoke");
    assert_eq!(
        dacl_without_auto_inherited(&baseline),
        dacl_without_auto_inherited(&sddl(&workspace))
    );
}

#[test]
fn process_memory_limit_refuses_a_three_gib_allocation() {
    let root = TempDir::with_prefix("sbx-mem");
    let workspace = root.path().join("ws");
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let (grant, _scratch) = prepare(&profile, &workspace, "mem-run");

    let exe = std::env::current_exe().expect("current exe");
    let spec = CommandSpec::new(exe).args([
        "--ignored".to_string(),
        "--exact".to_string(),
        "helper_memhog".to_string(),
        "--nocapture".to_string(),
    ]);
    let job = Job::create(sandbox_limits()).expect("job");
    job.set_process_memory_limit(sandbox::PROCESS_MEMORY_LIMIT_BYTES)
        .expect("process memory limit");
    let mut child =
        sandbox::spawn_restricted_in_job_piped(&spec, &job, &grant, None).expect("spawn");
    let stdout = read_all(child.take_stdout().expect("stdout"));
    let stderr = read_all(child.take_stderr().expect("stderr"));
    let code = wait_for_exit(&mut child).expect("child exited");
    assert_ne!(
        code, 0,
        "3 GiB allocation was not refused: {stdout} {stderr}"
    );
    assert!(
        stdout.contains("virtualalloc_failed"),
        "expected an allocation failure, got: {stdout} {stderr}"
    );
}

#[test]
#[ignore = "measurement: run with --release --ignored --exact measure_restricted_spawn_and_setup"]
fn measure_restricted_spawn_and_setup() {
    let root = TempDir::with_prefix("sbx-measure");
    let workspace = root.path().join("ws");
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&workspace).expect("workspace");
    populate(&workspace, 50, 100);

    let started = Instant::now();
    let (grant, _scratch) = prepare(&profile, &workspace, "measure-first");
    let first_total = started.elapsed();
    let first_grant = grant.first_grant_ms().expect("first grant");
    drop(grant);
    let mut warm = Vec::new();
    for index in 0..20 {
        let started = Instant::now();
        let (grant, _scratch) = prepare(&profile, &workspace, &format!("measure-warm-{index}"));
        warm.push(started.elapsed());
        assert!(grant.first_grant_ms().is_none());
    }
    warm.sort();
    println!(
        "setup 5,000 files: first total = {first_total:?}, first grant = {first_grant} ms, warm median = {:?}",
        warm[warm.len() / 2]
    );

    let grant = SandboxGrant::prepare(&profile, &workspace, "measure-spawn").expect("grant");
    let spec = CommandSpec::new(cmd()).raw_args("/c exit 0");
    let mut restricted = Vec::new();
    let mut job_only = Vec::new();
    for _ in 0..20 {
        let job = Job::create(sandbox_limits()).expect("job");
        job.set_process_memory_limit(sandbox::PROCESS_MEMORY_LIMIT_BYTES)
            .expect("process memory limit");
        let started = Instant::now();
        let mut child =
            sandbox::spawn_restricted_in_job_piped(&spec, &job, &grant, None).expect("spawn");
        let _ = child.take_stdout();
        let _ = child.take_stderr();
        wait_for_exit(&mut child).expect("exit");
        restricted.push(started.elapsed());

        let job = Job::create(sandbox_limits()).expect("job");
        let started = Instant::now();
        let mut child = job::spawn_in_job_piped(&spec, &job, None).expect("spawn");
        let _ = child.take_stdout();
        let _ = child.take_stderr();
        wait_for_exit(&mut child).expect("exit");
        job_only.push(started.elapsed());
    }
    fn median(mut values: Vec<Duration>) -> Duration {
        values.sort();
        values[values.len() / 2]
    }
    println!(
        "spawn median restricted={:?} job_only={:?}",
        median(restricted),
        median(job_only)
    );
}

#[test]
fn prepare_read_only_blocks_workspace_write_and_persists_revoked_state() {
    let root = TempDir::with_prefix("sbx-read-only");
    let workspace = root.path().join("ws");
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&workspace).expect("workspace");
    std::fs::write(workspace.join("existing.txt"), "hello").expect("file");

    let (grant, _scratch) = prepare(&profile, &workspace, "ro-setup");
    drop(grant);
    assert!(!sandbox::is_workspace_write_revoked(&profile, &workspace).expect("revoked check"));

    sandbox::revoke_workspace_write(&profile, &workspace).expect("revoke write");
    assert!(sandbox::is_workspace_write_revoked(&profile, &workspace).expect("revoked check"));

    let ro = SandboxGrant::prepare_read_only(&profile, "ro-run").expect("prepare_read_only");
    assert!(ro.is_read_only());
    assert!(ro.workspace_sid().is_empty());

    let job = Job::create(sandbox_limits()).expect("job");
    let target = workspace.join("blocked.txt");
    let spec = CommandSpec::new(cmd())
        .args(["/d", "/s", "/c", "echo nope > blocked.txt"])
        .current_dir(&workspace);
    let mut pipes =
        sandbox::spawn_restricted_in_job_piped(&spec, &job, &ro, None).expect("spawn read_only");
    let code = wait_for_exit(&mut pipes).expect("child exited");
    assert_ne!(code, 0, "writing to revoked workspace must fail");
    assert!(!target.exists(), "blocked.txt must not be created");
    drop(ro);

    // Grant restores writing and clears the revoked marker.
    sandbox::grant_workspace_write(&profile, &workspace).expect("grant write");
    assert!(!sandbox::is_workspace_write_revoked(&profile, &workspace).expect("revoked check"));
    let (rw, _scratch) = prepare(&profile, &workspace, "rw-after");
    let allowed = workspace.join("allowed.txt");
    let spec_ok = CommandSpec::new(cmd())
        .args(["/d", "/s", "/c", "echo ok > allowed.txt"])
        .current_dir(&workspace);
    let mut pipes_ok =
        sandbox::spawn_restricted_in_job_piped(&spec_ok, &job, &rw, None).expect("spawn rw");
    let code_ok = wait_for_exit(&mut pipes_ok).expect("child exited");
    assert_eq!(code_ok, 0, "granted workspace must allow writing");
    assert!(allowed.exists(), "allowed.txt must exist after grant");
}

#[test]
fn is_workspace_write_revoked_missing_journal_is_ok_corrupt_journal_is_err() {
    let root = TempDir::with_prefix("sbx-revoked-check");
    let workspace = root.path().join("ws");
    let profile = root.path().join("profile");
    std::fs::create_dir_all(&workspace).expect("workspace");

    // Missing workspaces.json: nothing was ever revoked.
    assert!(!sandbox::is_workspace_write_revoked(&profile, &workspace).expect("missing journal"));

    // Corrupt workspaces.json: Err, never a silent Ok(false).
    let sandbox_dir = profile.join("sandbox");
    std::fs::create_dir_all(&sandbox_dir).expect("sandbox dir");
    std::fs::write(sandbox_dir.join("workspaces.json"), "{ not json").expect("corrupt journal");
    assert!(
        sandbox::is_workspace_write_revoked(&profile, &workspace).is_err(),
        "corrupt workspaces.json must be an Err"
    );
}

// The two helpers below run in a child copy of this test binary. They are
// ignored so an ordinary `cargo test` never starts them directly.

#[test]
#[ignore = "helper for the job tests"]
#[allow(clippy::zombie_processes)] // the test kills it through the job
fn helper_spawn_child() {
    let exe = std::env::current_exe().expect("current exe");
    let child = std::process::Command::new(exe)
        .args(["--ignored", "--exact", "helper_sleep", "--nocapture"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn sleep helper");
    let pid_file = std::env::var_os("WINDAGENT_TREE_PID_FILE").expect("pid file env");
    std::fs::write(pid_file, child.id().to_string()).expect("write child pid");
}

#[test]
#[ignore = "helper for the job tests"]
fn helper_sleep() {
    thread::sleep(Duration::from_secs(60));
}

#[test]
#[ignore = "helper for the memory limit test"]
fn helper_memhog() {
    let size = 3usize * 1024 * 1024 * 1024;
    // SAFETY: VirtualAlloc has no preconditions; a null result is checked.
    let pointer =
        unsafe { VirtualAlloc(ptr::null(), size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
    if pointer.is_null() {
        // SAFETY: GetLastError has no preconditions and reads thread-local state.
        let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        println!("virtualalloc_failed={error}");
        std::process::exit(3);
    }
    for offset in (0..size).step_by(4096) {
        // SAFETY: the allocation above covers `size` bytes.
        unsafe { *pointer.cast::<u8>().add(offset) = 1 };
    }
    println!("virtualalloc_touched {size}");
    // SAFETY: release the allocation before exiting.
    unsafe {
        VirtualFree(pointer, 0, MEM_RELEASE);
    }
}
