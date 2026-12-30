//! Shared process lifecycle and service interfaces.

mod health;
pub mod input;
pub mod shutdown;

use std::{env, net::SocketAddr, process::ExitCode};
use tokio::net::TcpListener;

enum Command {
    Help,
    Serve(SocketAddr),
}

fn parse(args: &[String]) -> Result<Command, &'static str> {
    match args {
        [flag] if flag == "--help" => Ok(Command::Help),
        [cmd, flag] if cmd == "serve" && flag == "--help" => Ok(Command::Help),
        [cmd] if cmd == "serve" => Ok(Command::Serve(([127, 0, 0, 1], 3000).into())),
        [cmd, flag, addr] if cmd == "serve" && flag == "--bind" => addr
            .parse()
            .map(Command::Serve)
            .map_err(|_| "invalid --bind address, expected IP:PORT"),
        _ => Err("expected serve [--bind IP:PORT] or --help"),
    }
}

/// Shared entry point. Only compile-time package names are used in log records.
#[tokio::main(flavor = "current_thread")]
pub async fn run(app: &'static str) -> ExitCode {
    let args: Vec<_> = env::args_os()
        .skip(1)
        .map(|v| v.to_string_lossy().into_owned())
        .collect();
    let result = match parse(&args) {
        Ok(Command::Help) => {
            println!(
                "Usage: {app} serve [--bind IP:PORT] (default 127.0.0.1:3000)\n       {app} --help"
            );
            Ok(())
        }
        Ok(Command::Serve(address)) => serve(app, address).await,
        Err(message) => Err(message),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!(r#"{{"app":"{app}","event":"startup_error","error":"{message}"}}"#);
            ExitCode::FAILURE
        }
    }
}

async fn serve(app: &str, address: SocketAddr) -> Result<(), &'static str> {
    let signal = shutdown::listen().map_err(|_| "cannot install signal handlers")?;
    let listener = TcpListener::bind(address)
        .await
        .map_err(|_| "cannot bind listener")?;
    let bound = listener
        .local_addr()
        .map_err(|_| "cannot read bound address")?;
    println!(r#"{{"app":"{app}","event":"listening","address":"{bound}","ready":false}}"#);
    let server = axum::serve(listener, health::routes()).with_graceful_shutdown(signal);
    server.await.map_err(|_| "server failed")
}

pub mod cluster;
mod journal_rpc;
pub mod mesh;
pub mod ports;
pub mod snapshot;
