//! Session logs: names of the files, and writing them in the background.
//!
//! Only output of the server gets here. That can still be private, for example
//! when a server repeats what was typed, so only the user can read the files.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender, TryRecvError};
use tokio::task::{JoinHandle, spawn_blocking};

use crate::plain::Cleaner;
use crate::settings::Logging;
use crate::storage::{LogSettings, plain_reason};
use crate::text;

pub const DEFAULT_FILE_NAME: &str = "{folder}/{name}_{date}_{time}.log";

/// Pieces of output on their way to the file.
const BUFFER: usize = 32;
const FLUSH_AFTER: Duration = Duration::from_secs(1);
/// How long the end of a session waits for a slow disk.
const FINISH: Duration = Duration::from_secs(2);
/// In bytes. Most file systems allow 255 for the name of a file or folder.
const MAX_VALUE: usize = 120;
const MAX_NAME: usize = 230;
const MAX_NUMBER: u32 = 10_000;

/// Date and time where the user is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl LocalTime {
    fn date(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    fn time(self, separator: char) -> String {
        let Self {
            hour,
            minute,
            second,
            ..
        } = self;
        format!("{hour:02}{separator}{minute:02}{separator}{second:02}")
    }
}

/// What to log, and where.
#[derive(Debug, Clone)]
pub struct Options {
    pub logging: Logging,
    /// The folder for all logs.
    pub root: PathBuf,
    pub settings: LogSettings,
    /// Folders around the connection, outermost first.
    pub folders: Vec<String>,
    /// Name of the connection.
    pub name: String,
    pub now: fn() -> LocalTime,
}

impl Options {
    /// Path without the ending, and the ending with its dot. All parts are
    /// cleaned, so that the path stays inside the log folder.
    fn path(&self) -> (PathBuf, String) {
        let now = (self.now)();
        let folders: Vec<_> = self.folders.iter().map(|name| clean_value(name)).collect();
        let values = [
            ("{folder}", folders.join("/")),
            ("{name}", clean_value(&self.name)),
            ("{date}", now.date()),
            ("{time}", now.time('-')),
        ];
        // In one pass, because a name can look like a placeholder.
        let mut filled = String::new();
        let mut rest = self.settings.file_name.as_str();
        while let Some(c) = rest.chars().next() {
            if let Some((key, value)) = values.iter().find(|(key, _)| rest.starts_with(key)) {
                filled.push_str(value);
                rest = &rest[key.len()..];
            } else {
                filled.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
        // The dot in "10.0.0.1" is not the start of an ending.
        let ending = match self.settings.file_name.rsplit_once('.') {
            Some((_, ending))
                if (1..=10).contains(&ending.len())
                    && ending.chars().all(|c| c.is_ascii_alphanumeric()) =>
            {
                format!(".{ending}")
            }
            _ => String::new(),
        };
        let filled = filled.strip_suffix(&ending).unwrap_or(&filled);
        let mut path = self.root.clone();
        let mut parts: Vec<_> = filled
            .split('/')
            .filter(|part| !part.trim().is_empty())
            .map(|part| clean_part(part, MAX_NAME))
            .collect();
        if parts.is_empty() {
            parts.push("session".into());
        }
        path.extend(parts);
        (path, ending)
    }

    /// Creates a new file. One that exists is never touched.
    fn create(&self) -> io::Result<File> {
        let (path, ending) = self.path();
        // The path has at least one part below the root.
        let folder = path.parent().unwrap_or(Path::new("/"));
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
        for number in 1..=MAX_NUMBER {
            let mut name = path.clone().into_os_string();
            if number > 1 {
                name.push(format!("_{number}"));
            }
            name.push(&ending);
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(name);
            match file {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                other => return other,
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }
}

/// Where the log of a connection "web-01" in two folders would be, below the
/// folder for logs. For the settings page.
pub fn example(file_name: &str, now: fn() -> LocalTime) -> String {
    let options = Options {
        logging: Logging::Plain,
        root: PathBuf::new(),
        settings: LogSettings {
            file_name: file_name.into(),
            timestamps: false,
        },
        folders: vec!["Production".into(), "Zurich".into()],
        name: "web-01".into(),
        now,
    };
    let (path, ending) = options.path();
    format!("{}{ending}", path.display())
}

/// A name from the tree. It stays a single part of the path.
fn clean_value(value: &str) -> String {
    clean_part(&value.replace('/', "_"), MAX_VALUE)
}

/// A single file or folder name: not hidden, not "..", not too long.
fn clean_part(part: &str, max: usize) -> String {
    let mut part = text::clean(part, max).replace(['\n', '\\'], "_");
    part.truncate(part.floor_char_boundary(max));
    let part = part.trim();
    match part.strip_prefix('.') {
        Some(rest) => format!("_{rest}"),
        None if part.is_empty() => "_".into(),
        None => part.to_owned(),
    }
}

/// The log of one session.
pub(crate) struct Log {
    state: Mutex<State>,
    /// Current width of the terminal.
    columns: Arc<AtomicU32>,
}

enum State {
    /// Keeps what the server says before the login is done.
    Waiting(Options, Vec<u8>),
    Running(Sender<Vec<u8>>, JoinHandle<()>),
    Off,
}

impl Log {
    pub fn new(options: Option<Options>, columns: u32) -> Self {
        let state = match options {
            Some(options) if options.logging != Logging::Off => State::Waiting(options, Vec::new()),
            _ => State::Off,
        };
        Self {
            state: Mutex::new(state),
            columns: Arc::new(columns.into()),
        }
    }

    pub fn set_width(&self, columns: u32) {
        self.columns.store(columns, Ordering::Relaxed);
    }

    fn replace(&self, state: State) -> State {
        let mut current = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *current, state)
    }

    /// Creates the file. `None` if nothing is logged. `failed` is called with
    /// the reason if writing stops later, on a thread that may block.
    pub async fn start(
        &self,
        failed: impl FnOnce(String) + Send + 'static,
    ) -> Option<Result<(), String>> {
        let State::Waiting(options, early) = self.replace(State::Off) else {
            return None;
        };
        let columns = self.columns.clone();
        let opened = spawn_blocking(move || {
            let file = options.create()?;
            Ok::<_, io::Error>(Writer::new(file, &options, columns))
        });
        let mut writer = match opened.await {
            Ok(Ok(writer)) => writer,
            Ok(Err(error)) => return Some(Err(plain_reason(&error))),
            // Only while the program ends.
            Err(_) => return Some(Err("Ropewalk is closing".into())),
        };
        let (sender, receiver) = async_channel::bounded(BUFFER);
        let task = spawn_blocking(move || {
            let result = writer
                .write(&early)
                .and_then(|()| writer.write_all_from(&receiver));
            // Whoever waits for a free place in the channel goes on now.
            drop(receiver);
            if let Err(error) = result {
                failed(plain_reason(&error));
            }
        });
        self.replace(State::Running(sender, task));
        Some(Ok(()))
    }

    /// Waits if the disk is slower than the server. Does nothing after an error.
    pub async fn write(&self, bytes: &[u8]) {
        let sender = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            match &mut *state {
                State::Waiting(_, early) => {
                    early.extend_from_slice(bytes);
                    return;
                }
                State::Running(sender, _) => sender.clone(),
                State::Off => return,
            }
        };
        let _ = sender.send(bytes.to_vec()).await;
    }

    /// Returns once everything is in the file.
    pub async fn finish(&self) {
        if let State::Running(sender, task) = self.replace(State::Off) {
            drop(sender);
            if tokio::time::timeout(FINISH, task).await.is_err() {
                tracing::warn!("a session log could not be finished in time");
            }
        }
    }
}

struct Writer<W: Write> {
    file: BufWriter<W>,
    /// For plain logs.
    cleaner: Option<Cleaner>,
    columns: Arc<AtomicU32>,
    /// For the time before each line.
    now: Option<fn() -> LocalTime>,
}

impl<W: Write> Writer<W> {
    fn new(file: W, options: &Options, columns: Arc<AtomicU32>) -> Self {
        Self {
            file: BufWriter::with_capacity(64 * 1024, file),
            cleaner: (options.logging == Logging::Plain).then(Cleaner::new),
            columns,
            now: options.settings.timestamps.then_some(options.now),
        }
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let Some(cleaner) = &mut self.cleaner else {
            return self.file.write_all(bytes);
        };
        let stamp = self.now.map_or_else(String::new, |now| {
            let now = now();
            format!("{} {}  ", now.date(), now.time(':'))
        });
        let width = self.columns.load(Ordering::Relaxed) as usize;
        let text = cleaner.clean(bytes, width, &stamp);
        self.file.write_all(text.as_bytes())
    }

    /// Runs until the session ends.
    fn write_all_from(&mut self, pieces: &Receiver<Vec<u8>>) -> io::Result<()> {
        let mut flushed = Instant::now();
        loop {
            let piece = match pieces.try_recv() {
                Ok(piece) => piece,
                Err(TryRecvError::Closed) => break,
                Err(TryRecvError::Empty) => {
                    // Nothing to do, so nothing should be left in memory.
                    self.file.flush()?;
                    flushed = Instant::now();
                    match pieces.recv_blocking() {
                        Ok(piece) => piece,
                        Err(_) => break,
                    }
                }
            };
            self.write(&piece)?;
            if flushed.elapsed() >= FLUSH_AFTER {
                self.file.flush()?;
                flushed = Instant::now();
            }
        }
        if let Some(cleaner) = &mut self.cleaner {
            self.file.write_all(cleaner.finish().as_bytes())?;
        }
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn now() -> LocalTime {
        LocalTime {
            year: 2026,
            month: 3,
            day: 9,
            hour: 7,
            minute: 5,
            second: 1,
        }
    }

    fn options(template: &str, folders: &[&str], name: &str) -> Options {
        Options {
            logging: Logging::Plain,
            root: "/logs".into(),
            settings: LogSettings {
                file_name: template.into(),
                timestamps: false,
            },
            folders: folders.iter().map(|name| (*name).to_owned()).collect(),
            name: name.into(),
            now,
        }
    }

    fn path(template: &str, folders: &[&str], name: &str) -> String {
        let (path, ending) = options(template, folders, name).path();
        path.to_str().unwrap().to_owned() + &ending
    }

    #[test]
    fn fills_in_the_template() {
        let default = |folders: &[&str], name: &str| path(DEFAULT_FILE_NAME, folders, name);
        assert_eq!(
            default(&["Production", "Web servers"], "web-01"),
            "/logs/Production/Web servers/web-01_2026-03-09_07-05-01.log"
        );
        assert_eq!(default(&[], "web"), "/logs/web_2026-03-09_07-05-01.log");
        assert_eq!(path("{name}", &["A"], "10.0.0.1"), "/logs/10.0.0.1");
        assert_eq!(
            path("{date}/{name}.txt", &[], "a"),
            "/logs/2026-03-09/a.txt"
        );
        assert_eq!(path("", &[], "a"), "/logs/session");
        assert_eq!(
            path("{folder}/x.log", &["{name}"], "a"),
            "/logs/{name}/x.log"
        );
    }

    #[test]
    fn example_for_the_settings_page() {
        let now = || LocalTime {
            year: 2026,
            month: 1,
            day: 2,
            hour: 3,
            minute: 4,
            second: 5,
        };
        assert_eq!(
            example(DEFAULT_FILE_NAME, now),
            "Production/Zurich/web-01_2026-01-02_03-04-05.log"
        );
        assert_eq!(example("/../{name}", now), "_./web-01");
        assert_eq!(example("", now), "session");
    }

    #[test]
    fn names_cannot_leave_the_log_folder() {
        for bad in [
            "..",
            "../../etc/passwd",
            "/etc/passwd",
            ".",
            "",
            " .. ",
            "\u{202e}..",
            "\0..\n",
            ".\u{7}.",
            "~",
            "a/../../b",
        ] {
            for template in [
                DEFAULT_FILE_NAME,
                "{name}",
                "{folder}",
                "../{name}/{folder}",
            ] {
                let (path, _) = options(template, &[bad, bad], bad).path();
                let inside = path.strip_prefix("/logs").unwrap();
                assert!(inside.components().count() > 0);
                for part in inside.components() {
                    let std::path::Component::Normal(part) = part else {
                        panic!("{path:?} from {bad:?}");
                    };
                    let part = part.to_str().unwrap();
                    assert!(!part.starts_with('.') && text::is_plain(part), "{part:?}");
                }
            }
        }
        // A name is one level, whatever it contains.
        let escaped = path("{name}.log", &[], "../../x");
        assert_eq!(escaped, "/logs/_._.._x.log");
        assert_eq!(path("/etc/{name}", &[], "x"), "/logs/etc/x");
    }

    #[test]
    fn long_names_are_cut() {
        let long = "ü".repeat(500);
        let (path, ending) = options(DEFAULT_FILE_NAME, &[&long], &long).path();
        for part in path.components() {
            assert!(part.as_os_str().len() <= 240);
        }
        assert!(path.to_str().unwrap().ends_with("_2026-03-09_07-05-01"));
        assert_eq!(ending, ".log");
    }

    #[test]
    fn existing_files_are_not_overwritten() {
        let root = tempfile::tempdir().unwrap();
        let mut options = options(DEFAULT_FILE_NAME, &["A"], "web");
        options.root = root.path().join("logs");
        for text in ["one", "two", "three"] {
            options
                .create()
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
        }
        let folder = options.root.join("A");
        let name = "web_2026-03-09_07-05-01";
        for (file, text) in [("", "one"), ("_2", "two"), ("_3", "three")] {
            let path = folder.join(format!("{name}{file}.log"));
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        for folder in [&folder, &options.root] {
            let mode = fs::metadata(folder).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    /// Tells how much was written, and is full after some bytes.
    struct Disk {
        written: Sender<Vec<u8>>,
        free: usize,
    }

    impl Write for Disk {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.free < bytes.len() {
                return Err(io::ErrorKind::StorageFull.into());
            }
            self.free -= bytes.len();
            self.written.try_send(bytes.to_vec()).unwrap();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn writer(free: usize, options: &Options) -> (Writer<Disk>, Receiver<Vec<u8>>) {
        let (written, receiver) = async_channel::unbounded();
        let disk = Disk { written, free };
        (Writer::new(disk, options, Arc::new(80.into())), receiver)
    }

    #[test]
    fn output_is_in_the_file_soon() {
        let mut raw = options("", &[], "");
        raw.logging = Logging::Raw;
        let (mut writer, written) = writer(1000, &raw);
        let (sender, receiver) = async_channel::bounded(4);
        let thread = std::thread::spawn(move || writer.write_all_from(&receiver));
        sender.send_blocking(b"\x1b[1mhi\r".to_vec()).unwrap();
        // While the session is still open.
        let found = written.recv_blocking().unwrap();
        assert_eq!(found, b"\x1b[1mhi\r");
        drop(sender);
        thread.join().unwrap().unwrap();
    }

    #[test]
    fn a_full_disk_is_an_error() {
        let (mut writer, _written) = writer(5, &options("", &[], ""));
        let (sender, receiver) = async_channel::bounded(4);
        sender
            .send_blocking(b"more than fits\r\n".to_vec())
            .unwrap();
        let error = writer.write_all_from(&receiver).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    }

    #[test]
    fn puts_the_time_before_each_line() {
        let mut options = options("", &[], "");
        options.settings.timestamps = true;
        let (mut writer, written) = writer(1000, &options);
        let (sender, receiver) = async_channel::bounded(4);
        sender.send_blocking(b"one\r\ntwo".to_vec()).unwrap();
        drop(sender);
        writer.write_all_from(&receiver).unwrap();
        let mut text = Vec::new();
        while let Ok(part) = written.try_recv() {
            text.extend(part);
        }
        assert_eq!(
            String::from_utf8(text).unwrap(),
            "2026-03-09 07:05:01  one\n2026-03-09 07:05:01  two\n"
        );
    }
}
