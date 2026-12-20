use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn fetch(
    root: &Path,
    project: bool,
    run: &str,
    task: &str,
    artifact: &str,
    budget: u64,
    path: &str,
) -> (Value, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ravel"));
    command.arg("--at").arg(root).args([
        "--json",
        "pipeline",
        "preview",
        artifact,
        "--run",
        run,
        "--task",
        task,
        "--requests",
        "1",
        "--spool-budget",
        &budget.to_string(),
    ]);
    if project {
        command.arg("--project");
    }
    let mut server = Server(command.stdout(Stdio::piped()).spawn().unwrap());
    let reader = server.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(reader).read_line(&mut line).map(|_| line);
        let _ = tx.send(result);
    });
    let ready: Value =
        serde_json::from_str(&rx.recv_timeout(Duration::from_secs(15)).unwrap().unwrap()).unwrap();
    let address = ready["url"]
        .as_str()
        .unwrap()
        .strip_prefix("http://")
        .unwrap();
    let mut socket = TcpStream::connect(address).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        socket,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    worker.join().unwrap();
    assert!(server.0.wait().unwrap().success());
    let body = response.split_once("\r\n\r\n").unwrap().1;
    (ready, body.into())
}
