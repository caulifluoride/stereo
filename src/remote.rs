//! Controlling the Stereo that's running from a terminal: `stereo --next`, `stereo --status`,
//! `stereo --print-playing '<artist> - <title>'`. The running copy listens on a socket only its
//! user can reach; the command sends it one line and prints what comes back.

use std::path::PathBuf;

/// What the commands are, for `--help`.
pub const HELP: &str = "\
stereo [files and folders]     Open Stereo, adding them to the library

With Stereo running:
  --play-pause, --play, --pause, --stop, --next, --previous
  --volume 0-100 | +N | -N     Set or change the volume
  --seek M:SS | +N | -N        Go to a time, or forward or back by seconds
  --shuffle on|off|toggle      --repeat off|all|one
  --rate 0-5                   Rate the song playing
  --status                     Playing or paused, volume, shuffle, repeat, time
  --print-playing [pattern]    The song playing, by default '<artist> - <title>'
  --query search               Show a search in the window
  --print-query search         The files a search finds, one to a line
  --enqueue search             Add what a search finds to Up Next
";

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    PlayPause,
    Play,
    Pause,
    Stop,
    Next,
    Previous,
    /// To a level, 0 to 1, or by one.
    Volume(f32, bool),
    /// To a time in seconds, or by one.
    Seek(f32, bool),
    /// On or off, or whichever it isn't.
    Shuffle(Option<bool>),
    Repeat(crate::queue::Repeat),
    Rate(u8),
    Status,
    PrintPlaying(String),
    Query(String),
    PrintQuery(String),
    Enqueue(String),
}

/// A number to go to, or with a sign one to change by.
fn change(v: &str, read: impl Fn(&str) -> Option<f32>) -> Option<(f32, bool)> {
    match (v.strip_prefix('+'), v.strip_prefix('-')) {
        (Some(v), _) => Some((read(v)?, true)),
        (_, Some(v)) => Some((-read(v)?, true)),
        _ => Some((read(v)?, false)),
    }
}

fn number(v: &str) -> Option<f32> {
    v.parse().ok().filter(|n: &f32| n.is_finite() && *n >= 0.0)
}

fn time(v: &str) -> Option<f32> {
    v.split(':').try_fold(0.0, |all, part| Some(all * 60.0 + number(part)?))
}

/// Reads a command from the arguments: none if they aren't one, or what's wrong with it.
pub fn parse(args: &[String]) -> Option<Result<Cmd, String>> {
    use crate::queue::Repeat;
    let (name, inline) = match args.first()?.split_once('=') {
        Some((n, v)) => (n.to_string(), Some(v.to_string())),
        None => (args[0].clone(), None),
    };
    let value = inline.or_else(|| args.get(1).cloned());
    let need = |what: &str| value.clone().ok_or_else(|| format!("{name} needs {what}"));
    let wrong = |v: &str| format!("{name} can't be “{v}”");
    Some(match name.as_str() {
        "--play-pause" => Ok(Cmd::PlayPause),
        "--play" => Ok(Cmd::Play),
        "--pause" => Ok(Cmd::Pause),
        "--stop" => Ok(Cmd::Stop),
        "--next" => Ok(Cmd::Next),
        "--previous" => Ok(Cmd::Previous),
        "--status" => Ok(Cmd::Status),
        "--volume" => need("a level").and_then(|v| change(&v, number).map(|(n, by)| Cmd::Volume(n / 100.0, by)).ok_or_else(|| wrong(&v))),
        "--seek" => need("a time").and_then(|v| change(&v, time).map(|(n, by)| Cmd::Seek(n, by)).ok_or_else(|| wrong(&v))),
        "--shuffle" => need("on, off or toggle").and_then(|v| match v.as_str() {
            "on" => Ok(Cmd::Shuffle(Some(true))),
            "off" => Ok(Cmd::Shuffle(Some(false))),
            "toggle" => Ok(Cmd::Shuffle(None)),
            _ => Err(wrong(&v)),
        }),
        "--repeat" => need("off, all or one").and_then(|v| match v.as_str() {
            "off" => Ok(Cmd::Repeat(Repeat::Off)),
            "all" => Ok(Cmd::Repeat(Repeat::All)),
            "one" => Ok(Cmd::Repeat(Repeat::One)),
            _ => Err(wrong(&v)),
        }),
        "--rate" => need("a rating").and_then(|v| v.parse().ok().filter(|n| *n <= 5).map(Cmd::Rate).ok_or_else(|| wrong(&v))),
        "--print-playing" => Ok(Cmd::PrintPlaying(value.unwrap_or_else(|| "<artist|<artist> - ><title>".into()))),
        "--query" => need("a search").map(Cmd::Query),
        "--print-query" => need("a search").map(Cmd::PrintQuery),
        "--enqueue" => need("a search").map(Cmd::Enqueue),
        _ => return None,
    })
}

/// Where the running copy listens: the user's runtime folder, else beside the library.
#[cfg(unix)]
fn socket() -> Option<PathBuf> {
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        Some(d) => Some(PathBuf::from(d).join("stereo.sock")),
        None => Some(crate::library::path()?.with_file_name("stereo.sock")),
    }
}

/// Prints, minding nothing if whoever was reading has gone, as `head` does.
fn say(text: &str) {
    use std::io::Write;
    let _ = std::io::stdout().write_all(text.as_bytes());
}

/// Runs the command in the arguments, if there is one, and returns the exit code.
pub fn run(args: &[String]) -> Option<i32> {
    if args.first().is_some_and(|a| a == "--help" || a == "-h") {
        say(HELP);
        return Some(0);
    }
    if args.first().is_some_and(|a| a == "--version") {
        say(concat!("stereo ", env!("CARGO_PKG_VERSION"), "\n"));
        return Some(0);
    }
    if let Err(e) = parse(args)? {
        eprintln!("stereo: {e}");
        return Some(2);
    }
    Some(match send(args) {
        Ok(answer) => {
            say(&answer);
            0
        }
        Err(e) => {
            eprintln!("stereo: {e}");
            1
        }
    })
}

#[cfg(not(unix))]
fn send(_: &[String]) -> Result<String, String> {
    Err("controlling Stereo from the command line isn't available on this system".into())
}

#[cfg(unix)]
fn send(args: &[String]) -> Result<String, String> {
    use std::io::{Read, Write};
    let not_running = || "Stereo isn't running".to_string();
    let mut s = std::os::unix::net::UnixStream::connect(socket().ok_or_else(not_running)?).map_err(|_| not_running())?;
    let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(15)));
    let line = serde_json::to_string(args).map_err(|e| e.to_string())?;
    s.write_all(line.as_bytes()).and_then(|()| s.shutdown(std::net::Shutdown::Write)).map_err(|e| e.to_string())?;
    let mut out = String::new();
    s.read_to_string(&mut out).map_err(|e| format!("no answer: {e}"))?;
    match out.split_at_checked(1) {
        Some(("+", answer)) => Ok(answer.to_string()),
        Some((_, why)) => Err(why.to_string()),
        None => Err("no answer".into()),
    }
}

/// A command from the socket, and where its answer goes.
pub struct Request {
    pub cmd: Cmd,
    pub answer: std::sync::mpsc::Sender<Result<String, String>>,
}

/// The socket, while this copy of Stereo is the one listening on it.
pub struct Remote {
    #[cfg(unix)]
    path: PathBuf,
    rx: std::sync::mpsc::Receiver<Request>,
}

impl Remote {
    #[cfg(not(unix))]
    pub fn start(_: rune::Waker) -> Option<Remote> {
        None
    }

    #[cfg(unix)]
    pub fn start(wake: rune::Waker) -> Option<Remote> {
        Remote::listen(socket()?, wake)
    }

    #[cfg(unix)]
    fn listen(path: PathBuf, wake: rune::Waker) -> Option<Remote> {
        use std::io::{Read, Write};
        use std::os::unix::net::{UnixListener, UnixStream};
        use std::time::Duration;
        if UnixStream::connect(&path).is_ok() {
            // Another copy is running, and answers.
            return None;
        }
        // One left by a copy that didn't close tidily. Anything but a socket isn't ours.
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_socket()) {
            let _ = std::fs::remove_file(&path);
        }
        let listener = UnixListener::bind(&path).map_err(|e| eprintln!("stereo: no command line control: {e}")).ok()?;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        let (tx, rx) = std::sync::mpsc::channel();
        rune::task::spawn("stereo-remote", move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
                let mut line = String::new();
                if (&mut s).take(64 * 1024).read_to_string(&mut line).is_err() || line.is_empty() {
                    continue;
                }
                let parsed = serde_json::from_str::<Vec<String>>(&line).ok().and_then(|a| parse(&a));
                let answer = match parsed {
                    Some(Ok(cmd)) => {
                        let (answer, wait) = std::sync::mpsc::channel();
                        if tx.send(Request { cmd, answer }).is_err() {
                            return;
                        }
                        wake();
                        wait.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| Err("Stereo is busy".into()))
                    }
                    Some(Err(e)) => Err(e),
                    None => Err("Stereo didn't understand".into()),
                };
                let _ = match answer {
                    Ok(a) => write!(s, "+{a}"),
                    Err(e) => write!(s, "-{e}"),
                };
            }
        })
        .ok()?;
        Some(Remote { path, rx })
    }

    pub fn take(&self) -> Vec<Request> {
        self.rx.try_iter().collect()
    }
}

#[cfg(unix)]
impl Drop for Remote {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(a: &[&str]) -> Option<Result<Cmd, String>> {
        parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn arguments_read_as_commands() {
        assert_eq!(cmd(&["--next"]), Some(Ok(Cmd::Next)));
        assert_eq!(cmd(&["--volume", "50"]), Some(Ok(Cmd::Volume(0.5, false))));
        assert_eq!(cmd(&["--volume=-10"]), Some(Ok(Cmd::Volume(-0.1, true))));
        assert_eq!(cmd(&["--seek", "1:30"]), Some(Ok(Cmd::Seek(90.0, false))));
        assert_eq!(cmd(&["--seek", "+15"]), Some(Ok(Cmd::Seek(15.0, true))));
        assert_eq!(cmd(&["--query", "a = b"]), Some(Ok(Cmd::Query("a = b".into()))));
        assert!(matches!(cmd(&["--rate", "9"]), Some(Err(_))));
        assert!(matches!(cmd(&["--volume", "NaN"]), Some(Err(_))));
        assert!(matches!(cmd(&["--shuffle"]), Some(Err(_))));
        assert_eq!(cmd(&["/home/me/Music"]), None);
        assert_eq!(cmd(&["--snap", "out.png"]), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_stale_socket_is_replaced_and_a_live_one_left() {
        let path = std::env::temp_dir().join(format!("stereo-remote-{}.sock", std::process::id()));
        drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
        assert!(path.exists(), "left behind, as after a crash");
        let wake: rune::Waker = std::sync::Arc::new(|| {});
        let first = Remote::listen(path.clone(), wake.clone()).expect("takes over");
        assert!(Remote::listen(path.clone(), wake).is_none(), "one copy listens");
        drop(first);
        assert!(!path.exists());
    }
}
