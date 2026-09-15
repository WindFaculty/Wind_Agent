//! Connect the host console signal to the existing cancellation token.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use wind_model::domain::CancelToken;

pub struct ConsoleCancellation {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl ConsoleCancellation {
    pub fn new(cancel: &CancelToken) -> std::io::Result<Self> {
        let guard = wind_platform::os::terminal::InterruptGuard::install()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let token = cancel.clone();
        let worker = std::thread::Builder::new()
            .name("wind-console-cancel".into())
            .spawn(move || {
                while !stopped.load(Ordering::SeqCst) {
                    if guard.interrupted() {
                        token.cancel();
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for ConsoleCancellation {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
