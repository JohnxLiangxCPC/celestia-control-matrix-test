fn main() -> std::process::ExitCode {
    gateway_runtime::run(env!("CARGO_PKG_NAME"))
}
