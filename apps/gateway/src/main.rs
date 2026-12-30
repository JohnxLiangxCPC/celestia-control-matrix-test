use std::process::ExitCode;

fn main() -> ExitCode {
    if std::env::args().skip(1).eq(["check-import"]) {
        if let Err(reason) = gateway::imports::check() {
            eprintln!("Draft rejected ({reason})");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }
    if std::env::args().skip(1).eq(["oidc"]) {
        if gateway::oidc::start().is_err() {
            eprintln!("OIDC management unavailable.");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }
    if std::env::args().skip(1).eq(["webhooks"]) {
        if gateway::webhooks::start().is_err() {
            eprintln!("Webhook worker unavailable.");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }
    if std::env::args().skip(1).eq(["upstream"]) {
        if gateway::upstream::start().is_err() {
            eprintln!("Upstream gateway unavailable. Check local bindings and published revision.");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }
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
