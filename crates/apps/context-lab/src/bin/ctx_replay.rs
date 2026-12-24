//! CLI mỏng cho công cụ mô phỏng offline `ctx-replay` (CT0.2).

use windagent_context_lab as replay;

fn main() {
    let code = match replay::parse_args(std::env::args_os().skip(1)) {
        Ok(args) => replay::run_cli(&args),
        Err(error) => {
            eprintln!("{error}");
            replay::print_usage();
            2
        }
    };
    if code != 0 {
        std::process::exit(code);
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    #[test]
    fn missing_args_is_usage_error() {
        assert!(windagent_context_lab::parse_args(std::iter::empty::<OsString>()).is_err());
    }
}
