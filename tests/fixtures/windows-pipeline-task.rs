//! A native test executable with no shell parsing, network or external inputs.
use std::{
    env, fs,
    io::{self, Write},
    thread,
    time::Duration,
};

fn main() -> io::Result<()> {
    match env::args().nth(1).as_deref() {
        Some("write") => fs::write("result.txt", b"candidate\r\n"),
        Some("read") => io::stdout().write_all(&fs::read("result.txt")?),
        Some("compose") => {
            let mut bytes = fs::read("app/input.txt")?;
            bytes.extend(fs::read("lib/input.txt")?);
            fs::write("result.txt", bytes)
        }
        Some("preview") => {
            let mut bytes = fs::read("app/text")?;
            bytes.extend(fs::read("lib/text")?);
            fs::write("index.html", bytes)
        }
        Some("project-history-gate") => {
            if fs::read("app/pin.txt")? == b"1" && fs::read("lib/pin.txt")? == b"1" {
                std::process::exit(7);
            }
            Ok(())
        }
        Some("historical-gate") => {
            if fs::read("indicator.txt")?.starts_with(b"allow") {
                Ok(())
            } else {
                std::process::exit(7)
            }
        }
        Some("logger") => {
            io::stdout().write_all(&vec![b'x'; 1_100_000])?;
            io::stderr().write_all(b"bounded stderr")
        }
        Some("sleep") => {
            thread::sleep(Duration::from_secs(20));
            Ok(())
        }
        Some("lifecycle") => {
            let marker =
                |name| env::var_os(name).ok_or_else(|| io::Error::other("missing fixture marker"));
            fs::write(marker("RAVEL_FIXTURE_READY")?, b"started")?;
            thread::sleep(Duration::from_secs(4));
            fs::write(marker("RAVEL_FIXTURE_ENDED")?, b"ended")
        }
        _ => Err(io::Error::other("unknown native test command")),
    }
}
