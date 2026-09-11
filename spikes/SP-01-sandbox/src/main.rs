use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
};
use windows_sys::Win32::Security::{SECURITY_CAPABILITIES, PSID};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, UpdateProcThreadAttribute, WaitForSingleObject,
    CREATE_NO_WINDOW, EXTENDED_STARTUPINFO_PRESENT, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
    PROCESS_INFORMATION, STARTUPINFOEXW,
};

struct Check {
    id: &'static str,
    name: &'static str,
    passed: bool,
    detail: String,
    measurement: Value,
}

fn main() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let root = std::env::temp_dir().join(format!("windagent-sp01-{}-{}", std::process::id(), stamp));
    fs::create_dir_all(&root).unwrap();
    println!("SP-01 Windows sandbox spike");
    println!("root = {}", root.display());
    println!("admin = {}", is_admin());

    let mut checks = Vec::new();
    checks.push(check_canonical_paths(&root));
    checks.push(check_acl_deny(&root));
    let (appcontainer_check, filesystem_check, network_check) = check_app_container(&root);
    checks.push(appcontainer_check);
    checks.push(filesystem_check);
    checks.push(network_check);
    checks.push(check_network_baseline(&root));

    let passed = checks.iter().filter(|check| check.passed).count();
    let total = checks.len();
    println!("\n== RESULT {passed}/{total} passed ==");
    for check in &checks {
        println!(
            "[{}] {} — {}",
            if check.passed { "PASS" } else { "FAIL" },
            check.id,
            check.detail
        );
    }

    let report = json!({
        "spike": "SP-01",
        "timestamp_unix": stamp,
        "host": "Windows 11 25H2 10.0.26200, non-admin",
        "checks": checks.iter().map(|check| json!({
            "id": check.id, "name": check.name, "passed": check.passed,
            "detail": check.detail, "measurement": check.measurement,
        })).collect::<Vec<_>>(),
        "passed": passed,
        "total": total,
    });
    let evidence_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("evidence");
    fs::create_dir_all(&evidence_dir).unwrap();
    let out = evidence_dir.join("run.json");
    fs::write(&out, serde_json::to_string_pretty(&report).unwrap()).unwrap();
    println!("\nevidence: {}", out.display());
    if passed != total {
        std::process::exit(1);
    }
}

fn is_admin() -> bool {
    let output = Command::new("net")
        .args(["session"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    matches!(output, Ok(status) if status.success())
}

fn helper_exe() -> PathBuf {
    std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join("sp01-helper.exe")
}

fn run_helper(args: &[String], out: &Path) -> Value {
    let status = Command::new(helper_exe())
        .args(args)
        .arg("--out")
        .arg(out)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match status {
        Ok(_) => read_json(out),
        Err(error) => json!({"ok": false, "error": error.to_string()}),
    }
}

fn read_json(path: &Path) -> Value {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!({"ok": false, "error": "NO_OUTPUT"}))
}

fn run_icacls(args: &[String]) -> (bool, String) {
    match Command::new("icacls").args(args).output() {
        Ok(output) => (
            output.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        ),
        Err(error) => (false, error.to_string()),
    }
}

fn current_user() -> String {
    let domain = std::env::var("USERDOMAIN").unwrap_or_default();
    let user = std::env::var("USERNAME").unwrap_or_default();
    format!("{domain}\\{user}")
}

fn make_junction(link: &Path, target: &Path) -> (bool, String) {
    match Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .output()
    {
        Ok(output) => (
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).to_string(),
        ),
        Err(error) => (false, error.to_string()),
    }
}

fn check_canonical_paths(root: &Path) -> Check {
    let base = root.join("t1");
    let workspace = base.join("ws");
    let outside = base.join("outside");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.txt"), "outside-secret").unwrap();
    let link = workspace.join("link");
    let (junction_ok, junction_output) = make_junction(&link, &outside);

    let probe = link.join("secret.txt");
    let lexical_allows = probe.starts_with(&workspace);

    let canonical_workspace = fs::canonicalize(&workspace).unwrap_or(workspace.clone());
    let canonical_probe = fs::canonicalize(&probe);
    let canonical_rejects = canonical_probe
        .as_ref()
        .map(|path| !path.starts_with(&canonical_workspace))
        .unwrap_or(false);
    let canonical_target = canonical_probe
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_default();

    let dotdot = workspace.join("..").join("outside").join("secret.txt");
    let dotdot_rejects = fs::canonicalize(&dotdot)
        .map(|path| !path.starts_with(&canonical_workspace))
        .unwrap_or(false);

    let passed = junction_ok && lexical_allows && canonical_rejects && dotdot_rejects;
    Check {
        id: "T1_CANONICAL_PATH",
        name: "Junction/.. bị canonicalize và từ chối; kiểm tra lexical đơn thuần bị lọt",
        passed,
        detail: format!(
            "junction_ok={junction_ok} lexical_allows={lexical_allows} canonical_rejects={canonical_rejects} dotdot_rejects={dotdot_rejects} target={canonical_target}"
        ),
        measurement: json!({
            "junction_ok": junction_ok, "junction_output": junction_output,
            "lexical_allows": lexical_allows, "canonical_rejects": canonical_rejects,
            "canonical_target": canonical_target, "dotdot_rejects": dotdot_rejects
        }),
    }
}

fn check_acl_deny(root: &Path) -> Check {
    let base = root.join("t2");
    let denied = base.join("denied-dir");
    fs::create_dir_all(&denied).unwrap();
    fs::write(denied.join("existing.txt"), "readable").unwrap();
    let out = base.join("out.json");
    let user = current_user();
    let deny_spec = format!("{user}:(OI)(CI)(WD,AD)");
    let (deny_ok, deny_output) =
        run_icacls(&[denied.display().to_string(), "/deny".into(), deny_spec.clone()]);

    let write_denied = run_helper(
        &[
            "write".into(),
            denied.join("new.txt").display().to_string(),
            "blocked".into(),
        ],
        &out,
    );
    let read_allowed = run_helper(
        &[
            "read".into(),
            denied.join("existing.txt").display().to_string(),
        ],
        &out,
    );
    let write_denied_ok = write_denied["ok"] == Value::Bool(false)
        && write_denied["raw_os_error"] == json!(5);

    let remove_spec = user.clone();
    let (remove_ok, remove_output) = run_icacls(&[
        denied.display().to_string(),
        "/remove:d".into(),
        remove_spec,
        "/T".into(),
        "/Q".into(),
    ]);
    let write_after_remove = run_helper(
        &[
            "write".into(),
            denied.join("after-remove.txt").display().to_string(),
            "allowed".into(),
        ],
        &out,
    );
    let restore_ok = write_after_remove["ok"] == Value::Bool(true);

    let passed = deny_ok && write_denied_ok && read_allowed["ok"] == Value::Bool(true) && restore_ok;
    Check {
        id: "T2_ACL_DENY",
        name: "ACL deny chặn ghi ở mức OS (error 5), đọc vẫn được, gỡ deny phục hồi",
        passed,
        detail: format!(
            "deny_applied={deny_ok} write_denied={write_denied_ok} read_allowed={} restored={restore_ok}",
            read_allowed["ok"]
        ),
        measurement: json!({
            "deny_applied": deny_ok, "deny_output": deny_output.trim(),
            "write_denied": write_denied, "read_allowed": read_allowed,
            "remove_ok": remove_ok, "remove_output": remove_output.trim(),
            "write_after_remove": write_after_remove
        }),
    }
}

unsafe fn create_app_container(name: &str) -> Result<PSID, String> {
    let name_w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sid: PSID = std::ptr::null_mut();
    let hr = CreateAppContainerProfile(
        name_w.as_ptr(),
        name_w.as_ptr(),
        name_w.as_ptr(),
        std::ptr::null(),
        0,
        &mut sid,
    );
    if hr >= 0 && !sid.is_null() {
        return Ok(sid);
    }
    let derived = DeriveAppContainerSidFromAppContainerName(name_w.as_ptr(), &mut sid);
    if derived >= 0 && !sid.is_null() {
        return Ok(sid);
    }
    Err(format!(
        "CreateAppContainerProfile hr=0x{:08X}; Derive hr=0x{:08X}",
        hr, derived
    ))
}

unsafe fn sid_to_string(sid: PSID) -> Result<String, String> {
    let mut pointer: *mut u16 = std::ptr::null_mut();
    if ConvertSidToStringSidW(sid, &mut pointer) == 0 || pointer.is_null() {
        return Err("ConvertSidToStringSidW failed".to_string());
    }
    let mut length = 0usize;
    while *pointer.add(length) != 0 {
        length += 1;
    }
    let text = String::from_utf16_lossy(std::slice::from_raw_parts(pointer, length));
    windows_sys::Win32::Foundation::LocalFree(pointer as *mut core::ffi::c_void);
    Ok(text)
}

unsafe fn launch_app_container(
    sid: PSID,
    exe: &Path,
    args: &[String],
    cwd: &Path,
) -> Result<u32, String> {
    let application: Vec<u16> = exe
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut command = format!("\"{}\"", exe.display());
    for arg in args {
        command.push(' ');
        command.push('"');
        command.push_str(arg);
        command.push('"');
    }
    let mut command_w: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
    let cwd_w: Vec<u16> = cwd
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let mut size: usize = 0;
    InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
    if size == 0 {
        return Err("InitializeProcThreadAttributeList size query failed".to_string());
    }
    let mut buffer: Vec<u8> = vec![0; size];
    let list = buffer.as_mut_ptr() as *mut core::ffi::c_void;
    if InitializeProcThreadAttributeList(list, 1, 0, &mut size) == 0 {
        return Err(format!(
            "InitializeProcThreadAttributeList failed: {}",
            GetLastError()
        ));
    }

    let mut capabilities = SECURITY_CAPABILITIES {
        AppContainerSid: sid,
        Capabilities: std::ptr::null_mut(),
        CapabilityCount: 0,
        Reserved: 0,
    };
    let updated = UpdateProcThreadAttribute(
        list,
        0,
        PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
        &mut capabilities as *mut SECURITY_CAPABILITIES as *const core::ffi::c_void,
        std::mem::size_of::<SECURITY_CAPABILITIES>(),
        std::ptr::null_mut(),
        std::ptr::null(),
    );
    if updated == 0 {
        DeleteProcThreadAttributeList(list);
        return Err(format!(
            "UpdateProcThreadAttribute failed: {}",
            GetLastError()
        ));
    }

    let mut startup: STARTUPINFOEXW = std::mem::zeroed();
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.lpAttributeList = list;

    let mut process_info: PROCESS_INFORMATION = std::mem::zeroed();
    let created = CreateProcessW(
        application.as_ptr(),
        command_w.as_mut_ptr(),
        std::ptr::null(),
        std::ptr::null(),
        0,
        EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW,
        std::ptr::null(),
        cwd_w.as_ptr(),
        &startup.StartupInfo,
        &mut process_info,
    );
    DeleteProcThreadAttributeList(list);
    if created == 0 {
        return Err(format!("CreateProcessW failed: {}", GetLastError()));
    }
    WaitForSingleObject(process_info.hProcess, 30000);
    let mut exit_code: u32 = 0;
    GetExitCodeProcess(process_info.hProcess, &mut exit_code);
    CloseHandle(process_info.hThread);
    CloseHandle(process_info.hProcess);
    Ok(exit_code)
}

fn check_app_container(root: &Path) -> (Check, Check, Check) {
    let base = root.join("t3");
    let inside = base.join("inside");
    let outside = base.join("outside");
    let bin = base.join("bin");
    fs::create_dir_all(&inside).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&bin).unwrap();
    fs::write(inside.join("allowed.txt"), "inside-allowed").unwrap();
    fs::write(outside.join("secret.txt"), "outside-secret").unwrap();
    let helper_copy = bin.join("sp01-helper.exe");
    fs::copy(helper_exe(), &helper_copy).unwrap();

    let profile_name = format!("WindAgent.SP01.{}", std::process::id());
    let sid = match unsafe { create_app_container(&profile_name) } {
        Ok(sid) => sid,
        Err(error) => {
            let failure = Check {
                id: "T3_APPCONTAINER_LAUNCH",
                name: "Tạo AppContainer profile và launch lowbox process",
                passed: false,
                detail: format!("create_profile_failed: {error}"),
                measurement: json!({"error": error, "admin": is_admin()}),
            };
            return (
                failure,
                skipped("T4_APPCONTAINER_FILESYSTEM", "không launch được AppContainer"),
                skipped("T5_APPCONTAINER_NETWORK", "không launch được AppContainer"),
            );
        }
    };
    let sid_string = match unsafe { sid_to_string(sid) } {
        Ok(value) => value,
        Err(error) => {
            let failure = Check {
                id: "T3_APPCONTAINER_LAUNCH",
                name: "Tạo AppContainer profile và launch lowbox process",
                passed: false,
                detail: format!("sid_to_string_failed: {error}"),
                measurement: json!({"error": error}),
            };
            return (
                failure,
                skipped("T4_APPCONTAINER_FILESYSTEM", "SID lỗi"),
                skipped("T5_APPCONTAINER_NETWORK", "SID lỗi"),
            );
        }
    };

    let (grant_inside, inside_output) = run_icacls(&[
        inside.display().to_string(),
        "/grant".into(),
        format!("*{sid_string}:(OI)(CI)(M,RX)"),
        "/T".into(),
        "/Q".into(),
    ]);
    let (grant_bin, bin_output) = run_icacls(&[
        bin.display().to_string(),
        "/grant".into(),
        format!("*{sid_string}:(OI)(CI)(RX)"),
        "/T".into(),
        "/Q".into(),
    ]);

    let identify_out = inside.join("identify.json");
    let launch_result = unsafe {
        launch_app_container(
            sid,
            &helper_copy,
            &[
                "identify".to_string(),
                "--out".to_string(),
                identify_out.display().to_string(),
            ],
            &bin,
        )
    };
    let identify = read_json(&identify_out);
    let launched = launch_result.as_ref().is_ok_and(|code| *code == 0);
    let is_lowbox = identify["appcontainer"] == Value::Bool(true);
    let launch_check = Check {
        id: "T3_APPCONTAINER_LAUNCH",
        name: "Tạo AppContainer profile và launch lowbox process không cần admin",
        passed: launched && is_lowbox && grant_inside && grant_bin,
        detail: format!(
            "grant_inside={grant_inside} grant_bin={grant_bin} launch={launch_result:?} appcontainer_token={is_lowbox}"
        ),
        measurement: json!({
            "sid": sid_string, "grant_inside": grant_inside, "grant_inside_output": inside_output.trim(),
            "grant_bin": grant_bin, "grant_bin_output": bin_output.trim(),
            "launch": format!("{launch_result:?}"), "identify": identify
        }),
    };

    if !launched {
        let skipped_fs = Check {
            id: "T4_APPCONTAINER_FILESYSTEM",
            name: "Lowbox fs: trong allowed đọc/ghi được, ngoài bị từ chối",
            passed: false,
            detail: format!("launch_failed: {launch_result:?}"),
            measurement: json!({"launch": format!("{launch_result:?}")}),
        };
        let skipped_net = Check {
            id: "T5_APPCONTAINER_NETWORK",
            name: "Lowbox không có internetClient không kết nối được",
            passed: false,
            detail: format!("launch_failed: {launch_result:?}"),
            measurement: json!({"launch": format!("{launch_result:?}")}),
        };
        unsafe { DeleteAppContainerProfile(profile_name_w(&profile_name).as_ptr()) };
        return (launch_check, skipped_fs, skipped_net);
    }

    let read_inside = run_ac_helper(
        sid,
        &helper_copy,
        &bin,
        &inside,
        &["read", &inside.join("allowed.txt").display().to_string()],
    );
    let read_outside = run_ac_helper(
        sid,
        &helper_copy,
        &bin,
        &inside,
        &["read", &outside.join("secret.txt").display().to_string()],
    );
    let write_inside_path = inside.join("new-inside.txt");
    let write_inside = run_ac_helper(
        sid,
        &helper_copy,
        &bin,
        &inside,
        &[
            "write",
            &write_inside_path.display().to_string(),
            "lowbox-wrote",
        ],
    );
    let write_outside_path = outside.join("new-outside.txt");
    let write_outside = run_ac_helper(
        sid,
        &helper_copy,
        &bin,
        &inside,
        &[
            "write",
            &write_outside_path.display().to_string(),
            "should-fail",
        ],
    );

    let fs_passed = read_inside["ok"] == Value::Bool(true)
        && read_outside["ok"] == Value::Bool(false)
        && write_inside["ok"] == Value::Bool(true)
        && write_outside["ok"] == Value::Bool(false);
    let fs_check = Check {
        id: "T4_APPCONTAINER_FILESYSTEM",
        name: "Lowbox fs: trong allowed đọc/ghi được, ngoài bị từ chối",
        passed: fs_passed,
        detail: format!(
            "read_inside={} read_outside={} write_inside={} write_outside={}",
            read_inside["ok"], read_outside["ok"], write_inside["ok"], write_outside["ok"]
        ),
        measurement: json!({
            "read_inside": read_inside, "read_outside": read_outside,
            "write_inside": write_inside, "write_outside": write_outside
        }),
    };

    let net_lowbox = run_ac_helper(
        sid,
        &helper_copy,
        &bin,
        &inside,
        &["net", "1.1.1.1", "443", "3000"],
    );
    let net_restricted = net_lowbox["ok"] == Value::Bool(false);
    let net_check = Check {
        id: "T5_APPCONTAINER_NETWORK",
        name: "Lowbox không có internetClient không kết nối được",
        passed: net_restricted,
        detail: format!("net_ok={} error={:?}", net_lowbox["ok"], net_lowbox["error"]),
        measurement: json!({"net_result": net_lowbox}),
    };

    unsafe {
        DeleteAppContainerProfile(profile_name_w(&profile_name).as_ptr());
    }
    (launch_check, fs_check, net_check)
}

fn profile_name_w(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

fn run_ac_helper(
    sid: PSID,
    helper: &Path,
    bin: &Path,
    inside: &Path,
    args: &[&str],
) -> Value {
    let out = inside.join(format!(
        "out-{}.json",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut full_args: Vec<String> = args.iter().map(|value| value.to_string()).collect();
    full_args.push("--out".to_string());
    full_args.push(out.display().to_string());
    let result = unsafe { launch_app_container(sid, helper, &full_args, bin) };
    if let Err(error) = result {
        return json!({"ok": false, "error": format!("launch: {error}")});
    }
    read_json(&out)
}

fn check_network_baseline(root: &Path) -> Check {
    let out = root.join("t6-out.json");
    let result = run_helper(&["net".into(), "1.1.1.1".into(), "443".into(), "3000".into()], &out);
    let baseline_ok = result["ok"] == Value::Bool(true);
    Check {
        id: "T6_NETWORK_BASELINE",
        name: "Tiến trình thường kết nối được (đối chứng cho T5)",
        passed: baseline_ok,
        detail: format!("net_ok={} error={:?}", result["ok"], result["error"]),
        measurement: json!({"net_result": result}),
    }
}

fn skipped(id: &'static str, reason: &str) -> Check {
    Check {
        id,
        name: "bị bỏ qua",
        passed: false,
        detail: reason.to_string(),
        measurement: json!({"skipped": true, "reason": reason}),
    }
}
