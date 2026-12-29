use std::process::ExitCode;

fn main() -> ExitCode {
    if std::env::var("CELESTIA_SYNTHETIC").as_deref() == Ok("1")
        && std::env::args().skip(1).eq(["serve"])
    {
        if gateway::single::start().is_err() {
            eprintln!(
                "Synthetic gateway stopped unexpectedly. Check the database, configuration and listeners."
            );
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }
    gateway_runtime::run(env!("CARGO_PKG_NAME"))
}
