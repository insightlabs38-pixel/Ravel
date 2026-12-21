//! A native test executable with no shell parsing, network or external inputs.
use std::{
    env, fs,
    io::{self, Write},
    thread,
    time::{Duration, Instant},
};

fn main() -> io::Result<()> {
    match env::args().nth(1).as_deref() {
        Some("write") => fs::write("result.txt", b"candidate\r\n"),
        Some("read") => io::stdout().write_all(&fs::read("result.txt")?),
        Some("focused-copy") => {
            let path = env::args().nth(2).ok_or_else(|| io::Error::other("missing input"))?;
            fs::write("result.txt", fs::read(path)?)
        }
        Some("lfs-input") => {
            let hydrated = fs::read("hydrate.bin")?;
            let pointer = fs::read("pointer.bin")?;
            if hydrated != b"abc" || !pointer.starts_with(b"version ") {
                return Err(io::Error::other("unexpected LFS source scope"));
            }
            fs::write("result.txt", hydrated)
        }
        Some("project-lfs-input") => {
            let left = fs::read("apps/front/asset")?;
            let right = fs::read("deps/vendor/asset")?;
            if left != b"abc" || right != b"abc" {
                return Err(io::Error::other("unhydrated Project LFS input"));
            }
            fs::write("result.txt", [left, right].concat())
        }
        Some("project-gitlink-input") => {
            let mut bytes = fs::read("front/site/deps/pkg/page")?;
            bytes.extend(fs::read("third/renderer/deps/pkg/page")?);
            fs::write("index.html", bytes)
        }
        Some("gitlink-input") => {
            let bytes = fs::read("deps/package/page")?;
            fs::write("index.html", bytes)
        }
        Some("output-tree") => {
            fs::create_dir_all("dist/assets")?;
            fs::write("build-id", b"native Windows")?;
            for n in 0..384 {
                fs::write(format!("dist/assets/asset-{n}.txt"), format!("asset-{n}"))?;
            }
            Ok(())
        }
        Some("wide-static-site") => {
            fs::write("index.html", b"native Windows spooled site")?;
            fs::File::create("wide.bin")?.set_len(34 << 20)
        }
        Some("checked-relative-links") => {
            let root = env::args().nth(2).ok_or_else(|| io::Error::other("missing source mount"))?;
            let root = std::path::Path::new(&root);
            let pinned = fs::read(root.join("assets/item.txt"))?;
            let file = root.join("direct");
            let folder = root.join("relative-dir");
            let nested = root.join("view/deep/nested");
            if env::args().nth(3).as_deref() == Some("ordinary-only") {
                if fs::exists(&file)? || fs::exists(&folder)? || fs::exists(&nested)? {
                    return Err(io::Error::other("declared-only task received omitted links"));
                }
            } else if !fs::symlink_metadata(&file)?.file_type().is_symlink()
                || !fs::symlink_metadata(&folder)?.file_type().is_symlink()
                || fs::read(file)? != pinned
                || fs::read(folder.join("item.txt"))? != pinned
                || !fs::symlink_metadata(&nested)?.file_type().is_symlink()
                || fs::read(nested)? != pinned
            {
                return Err(io::Error::other("checked source link identity or target was not preserved"));
            }
            let mut result = pinned;
            if root != std::path::Path::new(".") {
                result.extend(fs::read("lib/pin.txt")?);
            }
            fs::write("result.txt", result)
        }
        Some("compose" | "compose-projected") => {
            if env::args().nth(1).as_deref() == Some("compose-projected")
                && ["app/pipeline.toml", "app/omitted.bin", "lib/omitted.bin"]
                    .iter()
                    .any(|path| fs::exists(path).unwrap_or(true))
            {
                return Err(io::Error::other(
                    "an unselected input entered the native task",
                ));
            }
            let mut bytes = fs::read("app/input.txt")?;
            bytes.extend(fs::read("lib/input.txt")?);
            fs::write("result.txt", bytes)
        }
        Some("preview-prepare") => fs::write("preview-input", b"exact prerequisite"),
        Some("preview-other") => {
            if fs::read("app/text")? == b"base app\n" {
                Ok(())
            } else {
                Err(io::Error::other("independent validator unavailable for candidate"))
            }
        }
        Some("preview" | "preview-focused") => {
            if env::args().nth(1).as_deref() == Some("preview-focused")
                && fs::read("preview-input")? != b"exact prerequisite"
            {
                return Err(io::Error::other("preview lost its prerequisite output"));
            }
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
        Some("isolated-fanout") => {
            let own = env::args()
                .nth(2)
                .ok_or_else(|| io::Error::other("missing fanout name"))?;
            let arrived = env::var_os("RAVEL_FANOUT_READY")
                .ok_or_else(|| io::Error::other("missing fanout marker"))?;
            let sibling = env::var_os("RAVEL_FANOUT_PEER")
                .ok_or_else(|| io::Error::other("missing sibling marker"))?;
            fs::write("private.tmp", own.as_bytes())?;
            let temp = std::path::PathBuf::from(env::var_os("TEMP").unwrap());
            fs::write(temp.join("task.txt"), own.as_bytes())?;
            fs::write(arrived, b"started")?;
            let deadline = Instant::now() + Duration::from_secs(8);
            while !std::path::Path::new(&sibling).is_file() {
                if Instant::now() > deadline {
                    return Err(io::Error::other("fanout task did not overlap its sibling"));
                }
                thread::sleep(Duration::from_millis(10));
            }
            if fs::read("private.tmp")? != own.as_bytes()
                || fs::read(temp.join("task.txt"))? != own.as_bytes()
            {
                return Err(io::Error::other(
                    "independent task workspace or temp was shared",
                ));
            }
            fs::write(format!("{own}.part"), own.as_bytes())
        }
        Some("isolated-join") => {
            if std::path::Path::new("private.tmp").exists() {
                return Err(io::Error::other(
                    "undeclared private input crossed task boundary",
                ));
            }
            let mut once = fs::read("left.part")?;
            once.extend_from_slice(b"+");
            once.extend(fs::read("right.part")?);
            fs::write("result.txt", once)
        }
        Some("timing-trace") => {
            let name = env::args().nth(2)
                .ok_or_else(|| io::Error::other("missing timing task name"))?;
            let trace = env::var_os("RAVEL_TIMING_TRACE")
                .ok_or_else(|| io::Error::other("missing timing trace path"))?;
            writeln!(fs::OpenOptions::new().create(true).append(true).open(trace)?, "{name}")?;
            thread::sleep(Duration::from_millis(90));
            fs::write(format!("{name}.txt"), name.as_bytes())
        }
        Some("weighted") => weighted(),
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

fn weighted() -> io::Result<()> {
    use std::path::PathBuf;
    let root = env::var_os("RAVEL_WEIGHTED_STATE")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("missing weighted state"))?;
    let wait = |name: &str| {
        let limit = Instant::now() + Duration::from_secs(8);
        while !root.join(name).is_file() {
            if Instant::now() > limit {
                return Err(io::Error::other(format!(
                    "weighted fixture did not observe {name}"
                )));
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    };
    match env::args().nth(2).as_deref() {
        Some("a") => {
            fs::write(root.join("a-ready"), b"active")?;
            wait("light-done")?;
            // Keep this heavy reservation occupied through a genuine overlap.
            thread::sleep(Duration::from_millis(100));
            fs::write(root.join("a-done"), b"exiting")?;
            fs::write("a.part", b"a")
        }
        Some("b") => {
            if !root.join("a-done").is_file() {
                return Err(io::Error::other("two heavy workers were admitted"));
            }
            fs::write("b.part", b"b")
        }
        Some("light") => {
            wait("a-ready")?;
            if root.join("a-done").is_file() {
                return Err(io::Error::other(
                    "light worker did not overlap heavy worker",
                ));
            }
            fs::write(root.join("light-done"), b"overlapped")?;
            fs::write("c.part", b"c")
        }
        Some("join") => {
            let mut output = fs::read("a.part")?;
            output.extend(fs::read("b.part")?);
            output.extend(fs::read("c.part")?);
            fs::write("result.txt", output)
        }
        _ => Err(io::Error::other("unknown weighted role")),
    }
}
