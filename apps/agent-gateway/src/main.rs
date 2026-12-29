mod service;
use std::process::ExitCode;
fn main() -> ExitCode {
    if gateway_runtime::cluster::enabled() {
        if gateway_runtime::cluster::serve("agent", service::routes()).is_err() {
            eprintln!("Data listener failed");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }
    gateway_runtime::run(env!("CARGO_PKG_NAME"))
}
