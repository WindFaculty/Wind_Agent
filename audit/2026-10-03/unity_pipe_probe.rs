use std::path::Path;
use std::time::Instant;
use wind_integration_unity::{ProcessUnityRunner, UnityHeadlessRunner, UnityInstall};
fn main() {
    let install = UnityInstall::mock_supported();
    for mode in ["small", "large"] {
        let mut runner = ProcessUnityRunner::new(1_000);
        let started = Instant::now();
        let result = runner.run_batchmode(&install, Path::new("."), "Audit.Probe", &[mode.to_string()]);
        match result {
            Ok(out) => {
                println!("mode={mode} elapsed_ms={} status=OK exit={} stdout_bytes={} stderr_bytes={}", started.elapsed().as_millis(), out.exit_code, out.stdout.len(), out.stderr.len());
                assert_eq!(mode, "small", "large-output runner unexpectedly completed");
                assert_eq!(out.exit_code, 0);
            }
            Err(err) => {
                println!("mode={mode} elapsed_ms={} status=ERR error={err:?}",started.elapsed().as_millis());
                assert_eq!(mode, "large", "small-output runner must succeed");
                assert!(matches!(err, wind_integration_unity::UnityError::RunnerTimeout(1_000)));
            }
        }
    }
}
