//! Chính sách tự co giãn tài nguyên máy ảo (G6 hotplug + G7 P9b AgentVm).
//!
//! Phần thuần (không I/O) được tách khỏi `vm.rs` để cả đường cũ mỗi phiên một
//! VM và máy ảo dùng chung `AgentVm` dùng chung luật: vCPU online 1..possible
//! nhân đôi sau 3 mẫu > 75 %, giảm 1 sau 30 mẫu < 25 %, cooldown 60 s; RAM
//! tăng 512 MiB sau 3 mẫu MemAvailable < 15 %, không vượt capacity.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;

/// Nhịp lấy mẫu CPU/RAM của chính sách tự co giãn.
pub(crate) const AUTOSCALE_SAMPLE_INTERVAL: Duration = Duration::from_secs(10);
/// Thời gian chờ tối thiểu sau mỗi lần đổi vCPU/RAM tự động.
pub(crate) const AUTOSCALE_COOLDOWN: Duration = Duration::from_secs(60);
pub(crate) const AUTOSCALE_HIGH_PERCENT: f64 = 75.0;
pub(crate) const AUTOSCALE_LOW_PERCENT: f64 = 25.0;
pub(crate) const AUTOSCALE_HIGH_SAMPLES: u32 = 3;
pub(crate) const AUTOSCALE_LOW_SAMPLES: u32 = 30;
/// Ngưỡng MemAvailable/MemTotal (%) và số mẫu liên tiếp để tự tăng RAM.
pub(crate) const MEMORY_AUTOSCALE_LOW_PERCENT: f64 = 15.0;
pub(crate) const MEMORY_AUTOSCALE_LOW_SAMPLES: u32 = 3;
pub(crate) const MEMORY_AUTOSCALE_STEP_MIB: u64 = 512;

const SAMPLE_MS_ENV: &str = "WINDAGENT_AGENT_VM_AUTOSCALE_SAMPLE_MS";
const COOLDOWN_MS_ENV: &str = "WINDAGENT_AGENT_VM_AUTOSCALE_COOLDOWN_MS";
const HIGH_SAMPLES_ENV: &str = "WINDAGENT_AGENT_VM_AUTOSCALE_HIGH_SAMPLES";
const LOW_SAMPLES_ENV: &str = "WINDAGENT_AGENT_VM_AUTOSCALE_LOW_SAMPLES";
const MEM_LOW_SAMPLES_ENV: &str = "WINDAGENT_AGENT_VM_AUTOSCALE_MEM_LOW_SAMPLES";

/// Ngưỡng/chu kỳ của chính sách; mặc định đúng hằng số G6, đọc env chỉ để
/// E2E chạy nhanh vòng tự co giãn thật mà không đổi hành vi sản phẩm.
#[derive(Debug, Clone)]
pub(crate) struct AutoscalePolicy {
    pub high_percent: f64,
    pub low_percent: f64,
    pub high_samples: u32,
    pub low_samples: u32,
    pub memory_low_percent: f64,
    pub memory_low_samples: u32,
    pub memory_step_mib: u64,
    pub cooldown: Duration,
}

impl Default for AutoscalePolicy {
    fn default() -> Self {
        Self {
            high_percent: AUTOSCALE_HIGH_PERCENT,
            low_percent: AUTOSCALE_LOW_PERCENT,
            high_samples: AUTOSCALE_HIGH_SAMPLES,
            low_samples: AUTOSCALE_LOW_SAMPLES,
            memory_low_percent: MEMORY_AUTOSCALE_LOW_PERCENT,
            memory_low_samples: MEMORY_AUTOSCALE_LOW_SAMPLES,
            memory_step_mib: MEMORY_AUTOSCALE_STEP_MIB,
            cooldown: AUTOSCALE_COOLDOWN,
        }
    }
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(default)
}

impl AutoscalePolicy {
    pub(crate) fn from_env() -> Self {
        let base = Self::default();
        Self {
            high_samples: u32::try_from(env_u64(HIGH_SAMPLES_ENV, u64::from(base.high_samples)))
                .unwrap_or(base.high_samples)
                .max(1),
            low_samples: u32::try_from(env_u64(LOW_SAMPLES_ENV, u64::from(base.low_samples)))
                .unwrap_or(base.low_samples)
                .max(1),
            memory_low_samples: u32::try_from(env_u64(
                MEM_LOW_SAMPLES_ENV,
                u64::from(base.memory_low_samples),
            ))
            .unwrap_or(base.memory_low_samples)
            .max(1),
            cooldown: Duration::from_millis(env_u64(
                COOLDOWN_MS_ENV,
                base.cooldown.as_millis() as u64,
            )),
            ..base
        }
    }
}

pub(crate) fn agent_vm_autoscale_sample_interval() -> Duration {
    Duration::from_millis(
        env_u64(SAMPLE_MS_ENV, AUTOSCALE_SAMPLE_INTERVAL.as_millis() as u64).max(1),
    )
}

/// Trạng thái thuần của chính sách tự co giãn vCPU (không I/O, dễ kiểm thử).
#[derive(Debug, Clone, Default)]
pub(crate) struct AutoscaleState {
    pub(crate) high_streak: u32,
    pub(crate) low_streak: u32,
    pub(crate) cooldown_until: Option<Instant>,
}

/// Một bước chính sách tự co giãn theo chính sách cho trước (gọi mỗi mẫu).
/// `utilization_percent` là CPU% của tiến trình OpenVMM chia cho số vCPU online.
pub(crate) fn autoscale_step_with(
    state: &AutoscaleState,
    utilization_percent: f64,
    online: u32,
    possible: u32,
    now: Instant,
    policy: &AutoscalePolicy,
) -> (AutoscaleState, Option<u32>) {
    let possible = possible.max(1);
    let online = online.clamp(1, possible);
    if let Some(until) = state.cooldown_until
        && now < until
    {
        return (
            AutoscaleState {
                cooldown_until: Some(until),
                ..AutoscaleState::default()
            },
            None,
        );
    }
    if utilization_percent > policy.high_percent {
        let high_streak = state.high_streak.saturating_add(1);
        if high_streak >= policy.high_samples {
            if online < possible {
                let next = online.saturating_mul(2).min(possible);
                if next > online {
                    return (
                        AutoscaleState {
                            cooldown_until: Some(now + policy.cooldown),
                            ..AutoscaleState::default()
                        },
                        Some(next),
                    );
                }
            }
            return (AutoscaleState::default(), None);
        }
        return (
            AutoscaleState {
                high_streak,
                low_streak: 0,
                cooldown_until: None,
            },
            None,
        );
    }
    if utilization_percent < policy.low_percent {
        if online > 1 {
            let low_streak = state.low_streak.saturating_add(1);
            if low_streak >= policy.low_samples {
                return (
                    AutoscaleState {
                        cooldown_until: Some(now + policy.cooldown),
                        ..AutoscaleState::default()
                    },
                    Some(online - 1),
                );
            }
            return (
                AutoscaleState {
                    high_streak: 0,
                    low_streak,
                    cooldown_until: None,
                },
                None,
            );
        }
        return (AutoscaleState::default(), None);
    }
    (AutoscaleState::default(), None)
}

/// Một bước chính sách tự co giãn vCPU với chính sách mặc định G6.
pub(crate) fn autoscale_step(
    state: &AutoscaleState,
    utilization_percent: f64,
    online: u32,
    possible: u32,
    now: Instant,
) -> (AutoscaleState, Option<u32>) {
    autoscale_step_with(
        state,
        utilization_percent,
        online,
        possible,
        now,
        &AutoscalePolicy::default(),
    )
}

/// Trạng thái thuần của chính sách tự co giãn RAM (không I/O, dễ kiểm thử).
#[derive(Debug, Clone, Default)]
pub(crate) struct MemoryAutoscaleState {
    pub(crate) low_streak: u32,
    pub(crate) cooldown_until: Option<Instant>,
}

/// Một bước chính sách tự co giãn RAM theo chính sách cho trước: MemAvailable/
/// MemTotal < ngưỡng trong N mẫu liên tiếp → tăng `memory_step_mib` (không vượt
/// capacity); KHÔNG tự giảm vì kernel hiện chưa có MEMORY_HOTREMOVE.
pub(crate) fn memory_autoscale_step_with(
    state: &MemoryAutoscaleState,
    available_percent: f64,
    current_mib: u64,
    capacity_mib: u64,
    now: Instant,
    policy: &AutoscalePolicy,
) -> (MemoryAutoscaleState, Option<u64>) {
    if let Some(until) = state.cooldown_until
        && now < until
    {
        return (
            MemoryAutoscaleState {
                cooldown_until: Some(until),
                ..MemoryAutoscaleState::default()
            },
            None,
        );
    }
    if available_percent < policy.memory_low_percent {
        let low_streak = state.low_streak.saturating_add(1);
        if low_streak >= policy.memory_low_samples {
            if current_mib < capacity_mib {
                let next = current_mib
                    .saturating_add(policy.memory_step_mib)
                    .min(capacity_mib);
                if next > current_mib {
                    return (
                        MemoryAutoscaleState {
                            cooldown_until: Some(now + policy.cooldown),
                            low_streak: 0,
                        },
                        Some(next),
                    );
                }
            }
            return (MemoryAutoscaleState::default(), None);
        }
        return (
            MemoryAutoscaleState {
                low_streak,
                cooldown_until: None,
            },
            None,
        );
    }
    (MemoryAutoscaleState::default(), None)
}

/// Một bước chính sách tự co giãn RAM với chính sách mặc định G6.
pub(crate) fn memory_autoscale_step(
    state: &MemoryAutoscaleState,
    available_percent: f64,
    current_mib: u64,
    capacity_mib: u64,
    now: Instant,
) -> (MemoryAutoscaleState, Option<u64>) {
    memory_autoscale_step_with(
        state,
        available_percent,
        current_mib,
        capacity_mib,
        now,
        &AutoscalePolicy::default(),
    )
}

/// Ảnh chụp tải/tài nguyên của một AgentVm cho một mẫu tự co giãn.
#[derive(Debug, Clone, Default)]
pub(crate) struct AgentVmAutoscaleSnapshot {
    pub running: bool,
    pub autoscale_cpu: bool,
    pub autoscale_memory: bool,
    /// % CPU tiến trình OpenVMM so với một lõi (tổng tải cả máy ảo).
    pub cpu_percent: Option<f64>,
    pub online_processors: u32,
    pub possible_processors: u32,
    pub mem_total_kib: Option<u64>,
    pub mem_available_kib: Option<u64>,
    pub current_memory_mib: u64,
    pub capacity_memory_mib: u64,
}

/// Các bước I/O của vòng tự co giãn AgentVm, tách để test bằng bản giả.
pub(crate) trait AgentVmAutoscaleOps: Send + Sync {
    fn snapshot(&self) -> BoxFuture<'_, Result<AgentVmAutoscaleSnapshot, String>>;
    fn set_online_cpus(&self, online: u32) -> BoxFuture<'_, Result<(), String>>;
    fn set_memory_mib(&self, total_mib: u64) -> BoxFuture<'_, Result<(), String>>;
}

/// Một mẫu tự co giãn của AgentVm: cập nhật trạng thái thuần và áp dụng quyết
/// định (nếu có) qua `ops`. Trả `Ok(false)` khi máy ảo không còn chạy để vòng
/// gọi dừng lại.
pub(crate) async fn agent_vm_autoscale_tick(
    ops: &dyn AgentVmAutoscaleOps,
    cpu_state: &mut AutoscaleState,
    memory_state: &mut MemoryAutoscaleState,
    policy: &AutoscalePolicy,
    now: Instant,
) -> Result<bool, String> {
    let sample = ops.snapshot().await?;
    if !sample.running {
        return Ok(false);
    }
    if sample.autoscale_cpu {
        if let Some(cpu_percent) = sample.cpu_percent {
            let possible = sample.possible_processors.max(1);
            let online = sample.online_processors.clamp(1, possible);
            let utilization = (cpu_percent / f64::from(online)).max(0.0);
            let (next_state, decision) =
                autoscale_step_with(cpu_state, utilization, online, possible, now, policy);
            *cpu_state = next_state;
            if let Some(next_online) = decision {
                ops.set_online_cpus(next_online.clamp(1, possible)).await?;
            }
        } else {
            *cpu_state = AutoscaleState::default();
        }
    } else {
        *cpu_state = AutoscaleState::default();
    }
    if sample.autoscale_memory {
        match (sample.mem_total_kib, sample.mem_available_kib) {
            (Some(total), Some(available)) if total > 0 => {
                let percent = 100.0 * available as f64 / total as f64;
                let capacity = sample.capacity_memory_mib.max(sample.current_memory_mib);
                let (next_state, decision) = memory_autoscale_step_with(
                    memory_state,
                    percent,
                    sample.current_memory_mib,
                    capacity,
                    now,
                    policy,
                );
                *memory_state = next_state;
                if let Some(next_mib) = decision {
                    ops.set_memory_mib(next_mib).await?;
                }
            }
            _ => *memory_state = MemoryAutoscaleState::default(),
        }
    } else {
        *memory_state = MemoryAutoscaleState::default();
    }
    Ok(true)
}

/// Vòng tự co giãn của AgentVm theo tổng tải (mặc định 10 s/mẫu). Dừng khi
/// `token` bị hủy hoặc máy ảo không còn chạy.
pub(crate) async fn agent_vm_autoscale_loop(
    ops: Arc<dyn AgentVmAutoscaleOps>,
    token: CancellationToken,
) {
    let policy = AutoscalePolicy::from_env();
    let interval = agent_vm_autoscale_sample_interval();
    let mut cpu_state = AutoscaleState::default();
    let mut memory_state = MemoryAutoscaleState::default();
    let mut last_error: Option<String> = None;
    loop {
        tokio::select! {
            () = token.cancelled() => break,
            () = tokio::time::sleep(interval) => {}
        }
        if token.is_cancelled() {
            break;
        }
        match agent_vm_autoscale_tick(
            ops.as_ref(),
            &mut cpu_state,
            &mut memory_state,
            &policy,
            Instant::now(),
        )
        .await
        {
            Ok(true) => last_error = None,
            Ok(false) => break,
            Err(error) => {
                if last_error.as_deref() != Some(error.as_str()) {
                    eprintln!("windagent-runtime-host: vòng tự co giãn AgentVm lỗi: {error}");
                    last_error = Some(error);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    struct FakeOps {
        snapshot: StdMutex<AgentVmAutoscaleSnapshot>,
        online_calls: StdMutex<Vec<u32>>,
        memory_calls: StdMutex<Vec<u64>>,
    }

    impl FakeOps {
        fn new(snapshot: AgentVmAutoscaleSnapshot) -> Arc<Self> {
            Arc::new(Self {
                snapshot: StdMutex::new(snapshot),
                online_calls: StdMutex::new(Vec::new()),
                memory_calls: StdMutex::new(Vec::new()),
            })
        }

        fn set_snapshot(&self, update: impl FnOnce(&mut AgentVmAutoscaleSnapshot)) {
            update(&mut self.snapshot.lock().expect("snapshot"));
        }

        fn online_calls(&self) -> Vec<u32> {
            self.online_calls.lock().expect("online calls").clone()
        }

        fn memory_calls(&self) -> Vec<u64> {
            self.memory_calls.lock().expect("memory calls").clone()
        }
    }

    impl AgentVmAutoscaleOps for FakeOps {
        fn snapshot(&self) -> BoxFuture<'_, Result<AgentVmAutoscaleSnapshot, String>> {
            Box::pin(async move { Ok(self.snapshot.lock().expect("snapshot").clone()) })
        }

        fn set_online_cpus(&self, online: u32) -> BoxFuture<'_, Result<(), String>> {
            Box::pin(async move {
                self.online_calls.lock().expect("online calls").push(online);
                self.snapshot.lock().expect("snapshot").online_processors = online;
                Ok(())
            })
        }

        fn set_memory_mib(&self, total_mib: u64) -> BoxFuture<'_, Result<(), String>> {
            Box::pin(async move {
                self.memory_calls
                    .lock()
                    .expect("memory calls")
                    .push(total_mib);
                self.snapshot.lock().expect("snapshot").current_memory_mib = total_mib;
                Ok(())
            })
        }
    }

    fn base_snapshot() -> AgentVmAutoscaleSnapshot {
        AgentVmAutoscaleSnapshot {
            running: true,
            autoscale_cpu: true,
            autoscale_memory: true,
            cpu_percent: Some(160.0),
            online_processors: 2,
            possible_processors: 4,
            mem_total_kib: Some(2048 * 1024),
            mem_available_kib: Some(1024 * 1024),
            current_memory_mib: 2048,
            capacity_memory_mib: 4096,
        }
    }

    #[tokio::test]
    async fn autoscale_agent_vm_tang_theo_tong_tai_nhieu_phien_va_khong_vuot_tran() {
        let ops = FakeOps::new(base_snapshot());
        let policy = AutoscalePolicy::default();
        let mut cpu = AutoscaleState::default();
        let mut mem = MemoryAutoscaleState::default();
        let start = Instant::now();
        // Tổng tải hai phiên bận = 160% một lõi / 2 vCPU online > 75% liên tiếp 3 mẫu.
        for i in 0..3 {
            let now = start + AUTOSCALE_SAMPLE_INTERVAL * i;
            let running = agent_vm_autoscale_tick(ops.as_ref(), &mut cpu, &mut mem, &policy, now)
                .await
                .expect("tick");
            assert!(running);
        }
        assert_eq!(ops.online_calls(), vec![4], "2 → 4 sau 3 mẫu tổng tải cao");

        // Đã ở trần possible=4: dù tải rất cao cũng không vượt.
        ops.set_snapshot(|snap| snap.cpu_percent = Some(900.0));
        for i in 3..12 {
            let now = start + AUTOSCALE_SAMPLE_INTERVAL * i;
            agent_vm_autoscale_tick(ops.as_ref(), &mut cpu, &mut mem, &policy, now)
                .await
                .expect("tick");
        }
        assert_eq!(ops.online_calls(), vec![4], "không vượt trần possible");
    }

    #[tokio::test]
    async fn autoscale_agent_vm_giam_khi_nhan_roi_va_khong_duoi_1() {
        let ops = FakeOps::new(AgentVmAutoscaleSnapshot {
            cpu_percent: Some(160.0),
            ..base_snapshot()
        });
        let policy = AutoscalePolicy::default();
        let mut cpu = AutoscaleState::default();
        let mut mem = MemoryAutoscaleState::default();
        let start = Instant::now();
        for i in 0..3 {
            agent_vm_autoscale_tick(
                ops.as_ref(),
                &mut cpu,
                &mut mem,
                &policy,
                start + AUTOSCALE_SAMPLE_INTERVAL * i,
            )
            .await
            .expect("tick");
        }
        assert_eq!(ops.online_calls(), vec![4]);
        // Dừng tải: qua cooldown 60 s rồi 30 mẫu thấp liên tiếp → giảm 1.
        ops.set_snapshot(|snap| snap.cpu_percent = Some(5.0));
        let after_cooldown = start + AUTOSCALE_SAMPLE_INTERVAL * 3 + AUTOSCALE_COOLDOWN;
        for i in 0..29 {
            let now = after_cooldown + AUTOSCALE_SAMPLE_INTERVAL * i;
            agent_vm_autoscale_tick(ops.as_ref(), &mut cpu, &mut mem, &policy, now)
                .await
                .expect("tick");
        }
        assert_eq!(ops.online_calls(), vec![4], "chưa đủ 30 mẫu thấp");
        agent_vm_autoscale_tick(
            ops.as_ref(),
            &mut cpu,
            &mut mem,
            &policy,
            after_cooldown + AUTOSCALE_SAMPLE_INTERVAL * 29,
        )
        .await
        .expect("tick");
        assert_eq!(ops.online_calls(), vec![4, 3], "nhàn rỗi phải giảm 1");

        // Vẽ tiếp xuống tới 1 rồi giữ nguyên, không giảm dưới 1.
        let mut now = after_cooldown + AUTOSCALE_COOLDOWN + AUTOSCALE_SAMPLE_INTERVAL * 40;
        for _ in 0..400 {
            agent_vm_autoscale_tick(ops.as_ref(), &mut cpu, &mut mem, &policy, now)
                .await
                .expect("tick");
            now += AUTOSCALE_SAMPLE_INTERVAL;
        }
        let calls = ops.online_calls();
        assert_eq!(*calls.last().expect("call"), 1);
        assert!(calls.iter().all(|value| *value >= 1));
    }

    #[tokio::test]
    async fn autoscale_agent_vm_ram_khong_vuot_capacity_va_trần_settings() {
        let ops = FakeOps::new(AgentVmAutoscaleSnapshot {
            cpu_percent: Some(10.0),
            mem_total_kib: Some(2048 * 1024),
            mem_available_kib: Some(200 * 1024),
            current_memory_mib: 2048,
            capacity_memory_mib: 4096,
            ..base_snapshot()
        });
        let policy = AutoscalePolicy::default();
        let mut cpu = AutoscaleState::default();
        let mut mem = MemoryAutoscaleState::default();
        let start = Instant::now();
        let mut now = start;
        for round in 0..10 {
            for sample in 0..3 {
                agent_vm_autoscale_tick(
                    ops.as_ref(),
                    &mut cpu,
                    &mut mem,
                    &policy,
                    now + AUTOSCALE_SAMPLE_INTERVAL * sample,
                )
                .await
                .expect("tick");
            }
            now += AUTOSCALE_COOLDOWN + AUTOSCALE_SAMPLE_INTERVAL * (round + 1);
        }
        let calls = ops.memory_calls();
        assert!(!calls.is_empty(), "RAM thấp phải tăng");
        assert!(
            calls.iter().all(|value| *value <= 4096),
            "không được vượt capacity: {calls:?}"
        );
        assert_eq!(*calls.last().expect("call"), 4096);
    }
}
