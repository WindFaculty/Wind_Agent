use super::*;

pub(super) fn validate_vm_name(name: &str) -> Result<(), String> {
    valid_session_id(name).then_some(()).ok_or_else(|| {
        format!("tên máy ảo dùng chung không hợp lệ: {name:?} (chỉ chữ, số, '-' và '_')")
    })
}

pub(super) fn validate_session_id(session_id: &str) -> Result<(), String> {
    valid_session_id(session_id).then_some(()).ok_or_else(|| {
        format!("mã phiên không hợp lệ: {session_id:?} (chỉ chữ, số, '-' và '_', không chứa '..')")
    })
}

pub(super) fn validate_binary_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 64
        || name == "."
        || name == ".."
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-.".contains(&byte))
    {
        return Err(format!(
            "tên binary nâng cấp không hợp lệ: {name:?} (chỉ chữ, số, '-', '_' và '.', tối đa 64 ký tự)"
        ));
    }
    Ok(())
}

pub(super) fn push_capped(target: &mut Vec<u8>, data: &[u8], cap: usize) {
    let room = cap.saturating_sub(target.len());
    if room > 0 {
        target.extend_from_slice(&data[..data.len().min(room)]);
    }
}

pub(super) fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        "không có thông báo lỗi".to_string()
    } else {
        trimmed
            .chars()
            .rev()
            .take(1000)
            .collect::<String>()
            .chars()
            .rev()
            .collect()
    }
}

pub(super) fn attach_session_script(session_id: &str) -> Result<String, String> {
    validate_session_id(session_id)?;
    let root = format!("/agents/{session_id}");
    let cg_parent = "/sys/fs/cgroup/windagent";
    let cg = format!("{cg_parent}/{session_id}");
    Ok(format!(
        "set -eu
mkdir -p {root}/work {root}/home {root}/tmp {root}/journal
rm -f {root}/pids
if [ -f /sys/fs/cgroup/cgroup.controllers ] && mkdir -p {cg_parent} 2>/dev/null && mkdir -p {cg} 2>/dev/null; then
  echo '+cpu +memory +io' > /sys/fs/cgroup/cgroup.subtree_control 2>/dev/null || true
  echo '+cpu +memory +io' > {cg_parent}/cgroup.subtree_control 2>/dev/null || true
  rm -f {root}/cgroup-unavailable
else
  echo 'cgroup v2 không có trong guest: chỉ tạo thư mục và ghi pid' > {root}/cgroup-unavailable
fi
"
    ))
}

pub(super) fn kill_session_script(session_id: &str) -> Result<String, String> {
    validate_session_id(session_id)?;
    let sid = shell_quote(session_id);
    Ok(format!(
        "set -eu
sid={sid}
cg=/sys/fs/cgroup/windagent/$sid
if [ -w \"$cg/cgroup.kill\" ]; then
  echo 1 > \"$cg/cgroup.kill\" 2>/dev/null || true
fi
if [ -r \"$cg/cgroup.procs\" ]; then
  while IFS= read -r p; do
    [ -n \"$p\" ] || continue
    kill -9 \"$p\" 2>/dev/null || true
  done < \"$cg/cgroup.procs\"
fi
pids=/agents/$sid/pids
if [ -r \"$pids\" ]; then
  while IFS= read -r p; do
    [ -n \"$p\" ] || continue
    kill -9 -\"$p\" 2>/dev/null || kill -9 \"$p\" 2>/dev/null || true
  done < \"$pids\"
  rm -f \"$pids\"
fi
"
    ))
}

pub(super) fn detach_session_script(session_id: &str, remove_data: bool) -> Result<String, String> {
    validate_session_id(session_id)?;
    let sid = shell_quote(session_id);
    let remove = if remove_data {
        format!("rm -rf /agents/{session_id}\n")
    } else {
        format!("rm -f /agents/{session_id}/pids\n")
    };
    Ok(format!(
        "set -eu
sid={sid}
rmdir /sys/fs/cgroup/windagent/$sid 2>/dev/null || true
{remove}"
    ))
}

pub(super) fn session_spawn_command(session_id: &str, argv: &[String]) -> Result<String, String> {
    validate_session_id(session_id)?;
    if argv.is_empty() {
        return Err("thiếu argv cho tiến trình của phiên".to_string());
    }
    for arg in argv {
        if arg.contains('\0') {
            return Err("argv chứa ký tự NUL không hợp lệ".to_string());
        }
    }
    let args = argv
        .iter()
        .map(|arg| shell_quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let cgroup_procs = format!("/sys/fs/cgroup/windagent/{session_id}/cgroup.procs");
    let pids_file = format!("/agents/{session_id}/pids");
    Ok(format!(
        "if [ -w {cgroup_procs} ]; then echo $$ > {cgroup_procs} 2>/dev/null || true; else echo $$ >> {pids_file} 2>/dev/null || true; fi; set -- {args}; exec \"$@\""
    ))
}

pub(super) fn session_spawn_env(
    session_id: &str,
    extra: &[(String, String)],
) -> Result<Vec<(String, String)>, String> {
    validate_session_id(session_id)?;
    let mut merged: Vec<(String, String)> = vec![
        ("PATH".to_string(), AGENT_SESSION_PATH.to_string()),
        ("HOME".to_string(), format!("/agents/{session_id}/home")),
        ("TMPDIR".to_string(), format!("/agents/{session_id}/tmp")),
        ("LANG".to_string(), "C.UTF-8".to_string()),
        ("TERM".to_string(), "dumb".to_string()),
    ];
    for (key, value) in extra {
        if key.is_empty() || key.contains('=') || key.contains('\0') {
            return Err(format!("tên biến môi trường không hợp lệ: {key:?}"));
        }
        if value.contains('\0') {
            return Err(format!("giá trị biến môi trường {key} chứa NUL"));
        }
        if let Some(existing) = merged.iter_mut().find(|(name, _)| name == key) {
            existing.1 = value.clone();
        } else {
            merged.push((key.clone(), value.clone()));
        }
    }
    Ok(merged)
}

pub(super) fn disk_usage_script() -> String {
    "export LC_ALL=C
mkdir -p /agents 2>/dev/null || true
echo '@@DF'
(df -B1 -P /agents 2>/dev/null || df -B1 -P /) || true
echo '@@DU'
du -sb /agents/* 2>/dev/null || true
"
    .to_string()
}

pub(super) fn build_upgrade_script(version_file: &str, target: &str, link: &str) -> String {
    let target = shell_quote(target);
    let link = shell_quote(link);
    let file = shell_quote(version_file);
    format!(
        "set -eu
mkdir -p /opt/windagent/bin
tmp=/opt/windagent/bin/.{version_file}.$$.tmp
cat > \"$tmp\"
chmod 755 \"$tmp\"
mv -f \"$tmp\" {target}
ln -sfn {file} {link}
"
    )
}

pub(super) fn session_processes_script(session_id: &str) -> Result<String, String> {
    validate_session_id(session_id)?;
    let sid = shell_quote(session_id);
    Ok(format!(
        "export LC_ALL=C
sid={sid}
cg=/sys/fs/cgroup/windagent/$sid
echo '@@CGROUP'
if [ -r \"$cg/cgroup.procs\" ]; then
  cat \"$cg/cgroup.procs\" 2>/dev/null || true
elif [ -r /agents/$sid/pids ]; then
  while IFS= read -r p; do
    [ -n \"$p\" ] || continue
    kill -0 \"$p\" 2>/dev/null && printf '%s\\n' \"$p\"
  done < /agents/$sid/pids
fi
echo '@@PROC'
btime=$(awk '/^btime /{{print $2}}' /proc/stat 2>/dev/null)
now=$(date +%s)
for p in $( (cat \"$cg/cgroup.procs\" 2>/dev/null || true; cat /agents/$sid/pids 2>/dev/null || true) | sort -u ); do
  [ -r \"/proc/$p/stat\" ] || continue
  cmd=$(tr '\\0' ' ' < \"/proc/$p/cmdline\" 2>/dev/null | sed 's/[[:space:]]\\+/ /g')
  [ -n \"$cmd\" ] || cmd=$(cat \"/proc/$p/comm\" 2>/dev/null || true)
  [ -n \"$cmd\" ] || continue
  rest=$(sed 's/^.*) //' \"/proc/$p/stat\" 2>/dev/null)
  ppid=$(printf '%s\\n' \"$rest\" | awk '{{print $2}}')
  start=$(printf '%s\\n' \"$rest\" | awk '{{print $20}}')
  uid=$(awk '/^Uid:/{{print $2; exit}}' \"/proc/$p/status\" 2>/dev/null)
  rss_pages=$(awk '{{print $2; exit}}' \"/proc/$p/statm\" 2>/dev/null)
  rss_kb=$(( ${{rss_pages:-0}} * 4 ))
  elapsed=0
  if [ -n \"$btime\" ] && [ -n \"$start\" ]; then
    elapsed=$(( now - btime - start / 100 ))
  fi
  [ \"$elapsed\" -ge 0 ] || elapsed=0
  printf '%s\\t%s\\t%s\\t%s\\t%s\\t%s\\n' \"$p\" \"${{ppid:-0}}\" \"${{uid:-}}\" \"$rss_kb\" \"$elapsed\" \"$cmd\"
done
"
    ))
}

pub(super) fn session_usage_script(session_id: &str) -> Result<String, String> {
    validate_session_id(session_id)?;
    let sid = shell_quote(session_id);
    Ok(format!(
        "export LC_ALL=C
cg=/sys/fs/cgroup/windagent/{sid}
echo '@@CPU'
cat \"$cg/cpu.stat\" 2>/dev/null || true
echo '@@MEM'
cat \"$cg/memory.current\" 2>/dev/null || true
echo '@@CPUMAX'
cat \"$cg/cpu.max\" 2>/dev/null || true
echo '@@MEMMAX'
cat \"$cg/memory.max\" 2>/dev/null || true
"
    ))
}

pub(super) fn session_limits_script(
    session_id: &str,
    cpu_percent: Option<u64>,
    memory_mib: Option<u64>,
) -> Result<String, String> {
    validate_session_id(session_id)?;
    let sid = shell_quote(session_id);
    let cpu = match cpu_percent {
        Some(0) => "max 100000".to_string(),
        Some(percent) => {
            let quota = percent.saturating_mul(1000);
            format!("{quota} 100000")
        }
        None => String::new(),
    };
    let mem = match memory_mib {
        Some(0) => "max".to_string(),
        Some(mib) => mib.saturating_mul(1024 * 1024).to_string(),
        None => String::new(),
    };
    let mut script = format!(
        "export LC_ALL=C
cg=/sys/fs/cgroup/windagent/{sid}
[ -d \"$cg\" ] || {{ echo 'cgroup không tồn tại' >&2; exit 1; }}
"
    );
    if !cpu.is_empty() {
        let value = shell_quote(&cpu);
        script.push_str(&format!("echo {value} > \"$cg/cpu.max\" || exit 1\n"));
    }
    if !mem.is_empty() {
        let value = shell_quote(&mem);
        script.push_str(&format!("echo {value} > \"$cg/memory.max\" || exit 1\n"));
    }
    Ok(script)
}

pub(super) fn orphan_dirs_script() -> String {
    "export LC_ALL=C
echo '@@DIRS'
for d in /agents/*; do
  [ -d \"$d\" ] || continue
  sid=${d##*/}
  case \"$sid\" in *[!A-Za-z0-9_-]*|\"\") continue;; esac
  bytes=$(du -sb \"$d\" 2>/dev/null | awk '{print $1}')
  printf '%s %s\\n' \"$sid\" \"${bytes:-0}\"
done
"
    .to_string()
}

pub(super) fn valid_guest_rel_path(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.starts_with('/')
        && !rel.contains('\0')
        && !rel.contains('\\')
        && rel
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

pub(super) fn parse_cgroup_processes(text: &str) -> Vec<VmProcess> {
    let mut cgroup_pids = HashSet::new();
    let mut in_proc = false;
    let mut processes = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        match line {
            "@@CGROUP" => {
                in_proc = false;
                continue;
            }
            "@@PROC" => {
                in_proc = true;
                continue;
            }
            _ => {}
        }
        if !in_proc {
            let trimmed = line.trim();
            if let Ok(pid) = trimmed.parse::<u32>() {
                cgroup_pids.insert(pid);
            }
            continue;
        }
        let mut parts = line.splitn(6, '\t');
        let Some(pid) = parts.next().and_then(|v| v.trim().parse::<u32>().ok()) else {
            continue;
        };
        if !cgroup_pids.contains(&pid) {
            continue;
        }
        let ppid = parts.next().and_then(|v| v.trim().parse::<u32>().ok());
        let uid = parts.next().map(str::trim).filter(|v| !v.is_empty());
        let rss_kb = parts.next().and_then(|v| v.trim().parse::<u64>().ok());
        let elapsed_s = parts.next().and_then(|v| v.trim().parse::<u64>().ok());
        let command = parts.next().unwrap_or_default().trim().to_string();
        if command.is_empty() {
            continue;
        }
        let user = uid.map(|value| {
            if value == "0" {
                "root".to_string()
            } else {
                value.to_string()
            }
        });
        processes.push(VmProcess {
            pid: windagent_protocol::v3::SafeU64::saturating(u64::from(pid)),
            ppid: ppid.map(|value| windagent_protocol::v3::SafeU64::saturating(u64::from(value))),
            user,
            cpu_percent_x100: None,
            rss_bytes: rss_kb.map(|kb| windagent_protocol::v3::SafeU64::saturating(kb * 1024)),
            elapsed_s: elapsed_s.map(windagent_protocol::v3::SafeU64::saturating),
            command,
        });
    }
    processes.sort_by_key(|process| process.pid.get());
    processes
}

pub(super) fn parse_session_usage(text: &str) -> Option<VmSessionResourceUsage> {
    let mut section = "";
    let mut cpu_usage_usec = None;
    let mut memory_bytes = None;
    let mut cpu_max_quota_us = None;
    let mut cpu_max_period_us = 100_000u64;
    let mut memory_max_bytes = None;
    let mut saw_section = false;
    for line in text.lines() {
        let trimmed = line.trim();
        match trimmed {
            "@@CPU" => {
                section = "cpu";
                saw_section = true;
                continue;
            }
            "@@MEM" => {
                section = "mem";
                continue;
            }
            "@@CPUMAX" => {
                section = "cpumax";
                continue;
            }
            "@@MEMMAX" => {
                section = "memmax";
                continue;
            }
            _ => {}
        }
        if trimmed.is_empty() {
            continue;
        }
        match section {
            "cpu" => {
                let mut parts = trimmed.split_whitespace();
                if parts.next() == Some("usage_usec") {
                    cpu_usage_usec = parts.next().and_then(|v| v.parse::<u64>().ok());
                }
            }
            "mem" => memory_bytes = trimmed.parse::<u64>().ok(),
            "cpumax" => {
                let mut parts = trimmed.split_whitespace();
                if let Some(quota) = parts.next() {
                    if quota == "max" {
                        cpu_max_quota_us = None;
                    } else if let Ok(value) = quota.parse::<u64>() {
                        cpu_max_quota_us = Some(value);
                    }
                }
                if let Some(period) = parts.next().and_then(|v| v.parse::<u64>().ok()) {
                    cpu_max_period_us = period;
                }
            }
            "memmax" => {
                if trimmed == "max" {
                    memory_max_bytes = None;
                } else if let Ok(value) = trimmed.parse::<u64>() {
                    memory_max_bytes = Some(value);
                }
            }
            _ => {}
        }
    }
    if !saw_section && cpu_usage_usec.is_none() && memory_bytes.is_none() {
        return None;
    }
    if cpu_usage_usec.is_none() && memory_bytes.is_none() {
        return None;
    }
    Some(VmSessionResourceUsage {
        cpu_usage_usec: windagent_protocol::v3::SafeU64::saturating(cpu_usage_usec.unwrap_or(0)),
        memory_bytes: windagent_protocol::v3::SafeU64::saturating(memory_bytes.unwrap_or(0)),
        cpu_max_quota_us: cpu_max_quota_us.map(windagent_protocol::v3::SafeU64::saturating),
        cpu_max_period_us: windagent_protocol::v3::SafeU64::saturating(cpu_max_period_us),
        memory_max_bytes: memory_max_bytes.map(windagent_protocol::v3::SafeU64::saturating),
    })
}

pub(super) fn parse_shared_orphan_dirs(
    text: &str,
    live_session_ids: &HashSet<String>,
    protected_prefixes: &[String],
) -> Vec<(String, u64)> {
    let mut orphans = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("@@") {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(session_id) = parts.next() else {
            continue;
        };
        if !valid_session_id(session_id) {
            continue;
        }
        if live_session_ids.contains(session_id)
            || protected_prefixes
                .iter()
                .any(|prefix| !prefix.is_empty() && session_id.starts_with(prefix))
        {
            continue;
        }
        let bytes = parts
            .next()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        orphans.push((session_id.to_string(), bytes));
    }
    orphans.sort_by(|a, b| a.0.cmp(&b.0));
    orphans
}
