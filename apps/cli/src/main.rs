fn main() {
    let cli = <wind_cli::Cli as clap::Parser>::parse();
    std::process::exit(wind_cli::run(cli));
}
