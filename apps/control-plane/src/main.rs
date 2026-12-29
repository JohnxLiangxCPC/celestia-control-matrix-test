mod replicated;
fn main() -> std::process::ExitCode {
    if gateway_runtime::cluster::enabled() {
        if replicated::run().is_err() {
            eprintln!("Control listener failed");
            return std::process::ExitCode::FAILURE;
        }
        return std::process::ExitCode::SUCCESS;
    }
    gateway_runtime::run(env!("CARGO_PKG_NAME"))
}
