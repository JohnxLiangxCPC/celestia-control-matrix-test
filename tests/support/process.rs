use std::{
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpStream},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use wait_timeout::ChildExt;

const LIMIT: Duration = Duration::from_secs(5);

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn probe(addr: SocketAddr, path: &str, expected: u16) {
    let mut stream = TcpStream::connect_timeout(&addr, LIMIT).unwrap();
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    stream.set_write_timeout(Some(LIMIT)).unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    assert!(
        line.starts_with(&format!("HTTP/1.1 {expected} ")),
        "{path}: {line}"
    );
    println!("{path} {expected}");
}

pub fn check(exe: &str, name: &str) {
    let mut child = Process(
        Command::new(exe)
            .args(["serve", "--bind", "127.0.0.1:0"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stdout = child.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let _ = tx.send(line);
        let _ = std::io::copy(&mut reader, &mut std::io::sink());
    });
    let line = rx.recv_timeout(LIMIT).expect("no listening event");
    let log: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(log["event"], "listening");
    assert_eq!(log["app"], name);
    assert_eq!(log["ready"], false);
    let addr: SocketAddr = log["address"].as_str().unwrap().parse().unwrap();
    assert_eq!(addr.ip(), std::net::Ipv4Addr::LOCALHOST);
    assert_ne!(addr.port(), 0);
    probe(addr, "/livez", 200);
    probe(addr, "/readyz", 503);
    probe(addr, "/missing", 404);
    assert!(
        Command::new("kill")
            .arg("-TERM")
            .arg(child.0.id().to_string())
            .status()
            .unwrap()
            .success()
    );
    let status = child
        .0
        .wait_timeout(LIMIT)
        .unwrap()
        .expect("shutdown timed out");
    println!("{name} {status}");
    assert!(status.success());
    assert_eq!(
        TcpStream::connect_timeout(&addr, LIMIT).unwrap_err().kind(),
        std::io::ErrorKind::ConnectionRefused
    );
}
