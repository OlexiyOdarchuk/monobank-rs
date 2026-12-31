//! One relay per state file: a second one, in another process or in this one, waits for
//! the first and reads the file only after it (the maintainer's decision of 2026-12-31,
//! the same in go-monobank-sdk).

use std::fs::{File, TryLockError};
use std::io::{self, BufRead as _, BufReader, ErrorKind, Write as _};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use futures_util::FutureExt as _;
use monobank_core::Error;

use super::super::lock::{LockError, Patience, StateLock, open, take, wait, wait_with};
use super::*;
use crate::webhook::{Receiver, ReceiverBuilder};

/// More than any wait here needs: a test that gets there has failed.
const LONG: Patience = Patience {
    limit: Duration::from_secs(60),
    every: Duration::from_millis(5),
};
const SHORT: Patience = Patience {
    limit: Duration::from_millis(60),
    every: Duration::from_millis(5),
};

fn builder(path: &Path) -> ReceiverBuilder {
    Receiver::builder()
        .relay_any_account()
        .relay_api(RelayApi::new(INGRESS).state_file(path))
}

fn ids(receiver: &Receiver) -> Vec<String> {
    let keys = receiver.relay().keys().unwrap();
    keys.iter().map(|key| key.id.to_string()).collect()
}

async fn issue(receiver: &Receiver) -> String {
    let issued = receiver.relay().issue_key(KeyRequest::new("bot")).await;
    issued.unwrap().info.id.to_string()
}

fn lock_file(path: &Path) -> PathBuf {
    path.with_file_name("state.json.lock")
}

#[track_caller]
fn in_use<T>(result: Result<T, Error>, path: &Path) {
    let Err(error) = result else {
        panic!("it started");
    };
    assert!(matches!(error, Error::StateFileInUse), "{error:?}");
    let text = format!("{error} {error:?}");
    let dir = path.parent().unwrap().to_str().unwrap();
    assert!(
        !text.contains(dir) && !text.contains("state.json"),
        "{text}"
    );
}

// ---------------------------------------------------------------- two processes

const CHILD: &str = "MONOBANK_TEST_STATE_LOCK_CHILD";
const SAYS: &str = "relay-child:";

/// The other process: this test binary, running only `the_other_process`.
struct Other {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl Other {
    /// Returns once it has the state file.
    fn start(path: &Path) -> Self {
        Self::start_in(path.parent().unwrap(), path)
    }

    /// `path` may be relative to `dir`.
    fn start_in(dir: &Path, path: &Path) -> Self {
        let name = std::thread::current().name().unwrap().to_owned();
        let module = name.rsplit_once("::").unwrap().0;
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--nocapture", "--test-threads=1"])
            .arg(format!("{module}::the_other_process"))
            .env(CHILD, path)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut other = Self {
            child,
            stdin,
            stdout,
        };
        assert_eq!(other.hears(), "started");
        other
    }

    fn hears(&mut self) -> String {
        loop {
            let mut line = String::new();
            assert_ne!(self.stdout.read_line(&mut line).unwrap(), 0, "it ended");
            // The test harness writes on the same line.
            if let Some((_, said)) = line.split_once(SAYS) {
                return said.trim().to_owned();
            }
        }
    }

    fn tell(&mut self, word: &str) {
        writeln!(self.stdin.as_mut().unwrap(), "{word}").unwrap();
    }
}

impl Drop for Other {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

/// Not a test of its own: what [`Other`] runs. Has the state file until it is told to
/// stop, then issues one more key, shuts down and lives on until its input ends. With a
/// relative path it leaves its working directory once it has started.
#[tokio::test]
async fn the_other_process() {
    let Some(path) = std::env::var_os(CHILD) else {
        return;
    };
    let path = Path::new(&path);
    let receiver = builder(path).build().unwrap();
    if path.is_relative() {
        std::env::set_current_dir("elsewhere").unwrap();
    }
    println!("{SAYS}started");
    let mut lines = io::stdin().lines();
    if lines.next().is_none() {
        return;
    }
    let last = issue(&receiver).await;
    receiver.relay().shutdown(Duration::from_secs(1)).await;
    println!("{SAYS}{last}");
    lines.next();
}

#[tokio::test]
async fn a_second_process_starts_once_the_first_has_stopped_with_all_it_saved() {
    let path = temp_file("lock-stops");
    let mut first = Other::start(&path);
    in_use(builder(&path).build(), &path);
    let mut second = Box::pin(builder(&path).build_within(LONG));
    assert!((&mut second).now_or_never().is_none(), "it waits");
    first.tell("stop");
    let second = second.await.unwrap();
    // The first still runs: `shutdown` gave the file away, not its end.
    assert!(first.child.try_wait().unwrap().is_none());
    assert_eq!(ids(&second), [first.hears()]);
}

#[tokio::test]
async fn a_second_process_does_not_start_while_the_first_never_stops() {
    let path = temp_file("lock-stays");
    let mut first = Other::start(&path);
    let begun = std::time::Instant::now();
    in_use(builder(&path).build_within(SHORT).await, &path);
    assert!(begun.elapsed() >= SHORT.limit);
    first.tell("stop");
    let last = first.hears();
    assert_eq!(ids(&builder(&path).build().unwrap()), [last]);
}

#[tokio::test]
async fn a_second_process_starts_when_the_first_is_killed() {
    let path = temp_file("lock-killed");
    let mut first = Other::start(&path);
    let mut second = Box::pin(builder(&path).build_within(LONG));
    assert!((&mut second).now_or_never().is_none(), "it waits");
    first.child.kill().unwrap();
    first.child.wait().unwrap();
    second.await.unwrap();
    assert!(lock_file(&path).exists());
}

/// The path is made absolute once, so the file and its lock stay together.
#[tokio::test]
async fn a_relative_path_stays_the_same_file_when_the_working_directory_changes() {
    let path = temp_file("lock-relative");
    let dir = path.parent().unwrap();
    std::fs::create_dir(dir.join("elsewhere")).unwrap();
    let mut first = Other::start_in(dir, Path::new("state.json"));
    in_use(builder(&path).build(), &path);
    first.tell("stop");
    let last = first.hears();
    assert_eq!(ids(&builder(&path).build().unwrap()), [last]);
    let elsewhere = std::fs::read_dir(dir.join("elsewhere")).unwrap();
    assert_eq!(elsewhere.count(), 0);
}

/// `link/..` is the parent of what the link points to: simplified, it would be another
/// directory. (Windows itself simplifies it.)
#[cfg(unix)]
#[tokio::test]
async fn two_dots_after_a_symlink_are_not_simplified() {
    let beside = temp_file("lock-dots");
    let dir = beside.parent().unwrap();
    std::fs::create_dir(dir.join("elsewhere")).unwrap();
    std::fs::create_dir_all(dir.join("real/sub")).unwrap();
    std::os::unix::fs::symlink("real/sub", dir.join("link")).unwrap();
    let mut first = Other::start_in(dir, Path::new("link/../state.json"));
    let path = dir.join("real/state.json");
    in_use(builder(&path).build(), &path);
    first.tell("stop");
    let last = first.hears();
    assert_eq!(ids(&builder(&path).build().unwrap()), [last]);
    assert!(!beside.exists() && !lock_file(&beside).exists());
}

// ---------------------------------------------------------------- one process

#[tokio::test]
async fn two_receivers_of_one_process_follow_the_same_rule() {
    let path = temp_file("lock-one-process");
    let first = builder(&path).build().unwrap();
    let clone = first.clone();
    in_use(builder(&path).build(), &path);
    in_use(builder(&path).build_within(SHORT).await, &path);
    let key = issue(&first).await;
    drop(first);
    in_use(builder(&path).build(), &path);
    drop(clone);
    let second = builder(&path).build_within(SHORT).await.unwrap();
    assert_eq!(ids(&second), [key]);
    // Shut down, it saves nothing more, and need not be dropped.
    second.relay().shutdown(Duration::ZERO).await;
    builder(&path).build().unwrap();
}

#[tokio::test]
async fn the_lock_file_is_never_deleted_so_a_third_relay_meets_the_second() {
    let path = temp_file("lock-three");
    let first = builder(&path).build().unwrap();
    // The third has the file open from before the first stops.
    let third = File::options().write(true).open(lock_file(&path)).unwrap();
    first.relay().shutdown(Duration::ZERO).await;
    drop(first);
    assert!(lock_file(&path).exists());
    let second = builder(&path).build().unwrap();
    assert!(matches!(third.try_lock(), Err(TryLockError::WouldBlock)));
    in_use(builder(&path).build(), &path);
    drop(second);
    third.try_lock().unwrap();
}

#[tokio::test]
async fn without_a_state_file_nothing_is_locked_or_waited_for() {
    let build = || {
        Receiver::builder()
            .relay_any_account()
            .relay_api(RelayApi::new(INGRESS))
    };
    let first = build().build_async().now_or_never().unwrap().unwrap();
    let second = build().build().unwrap();
    issue(&first).await;
    assert!(ids(&second).is_empty());
}

#[tokio::test]
async fn a_start_that_fails_later_leaves_nothing_locked() {
    let path = temp_file("lock-fails");
    std::fs::write(&path, "not json").unwrap();
    let error = builder(&path).build().unwrap_err();
    assert!(error.to_string().contains("not JSON"), "{error}");
    // The keys load; the targets do not.
    let target = r#"{"version":1,"keys":[],"targets":[{"id":"x","url":"https://a.example/",
        "filter":{},"owner":"admin","paused":false,"createdAt":1}]}"#;
    std::fs::write(&path, target).unwrap();
    let error = builder(&path).build().unwrap_err();
    assert!(error.to_string().contains("target 0"), "{error}");
    std::fs::remove_file(&path).unwrap();
    builder(&path).build().unwrap();
}

/// They may be those of a save the other relay is making.
#[tokio::test]
async fn temporary_files_are_removed_only_with_the_lock_held() {
    let path = temp_file("lock-temps");
    let first = builder(&path).build().unwrap();
    let temp = path.with_file_name(".state.json.tmp-0123");
    std::fs::write(&temp, "").unwrap();
    in_use(builder(&path).build(), &path);
    in_use(builder(&path).build_within(SHORT).await, &path);
    assert!(temp.exists());
    drop(first);
    builder(&path).build().unwrap();
    assert!(!temp.exists());
}

#[tokio::test]
async fn wrong_options_are_told_before_the_wait() {
    let path = temp_file("lock-options");
    let _first = builder(&path).build().unwrap();
    let wrong = Receiver::builder()
        .relay_any_account()
        .relay_api(RelayApi::new(INGRESS).state_file(&path).max_keys(0));
    let error = wrong.build_async().now_or_never().unwrap().unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
}

/// The lock outlives the receiver while a save runs, and `shutdown` waits for the save
/// before it gives the lock away.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_lock_is_held_until_the_last_save_is_over() {
    for shut_down in [false, true] {
        let path = temp_file("lock-save");
        let writer = SlowWriter::new();
        let api = slow_api(&writer, &path);
        let issue = tokio::spawn({
            let api = Arc::clone(&api);
            async move { api.keys.issue(KeyRequest::new("").into()).await.map(drop) }
        });
        writer.entered.notified().await;
        // The caller goes away; the save does not.
        issue.abort();
        let _ = issue.await;
        let closing = tokio::spawn(async move {
            if shut_down {
                api.stop_changes();
                api.close().await;
            }
            // Kept to the end of the test when shut down.
            shut_down.then_some(api)
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        let meanwhile = take(&path).map(drop);
        // Before the assertion: a save that never ends would hold up the runtime's end.
        writer.open_once();
        assert!(
            matches!(meanwhile, Err(LockError::InUse)),
            "{shut_down}: {meanwhile:?}"
        );
        let _api = closing.await.unwrap();
        wait(&path, LONG).await.unwrap();
        assert_eq!(writer.writes.load(Ordering::SeqCst), 1, "{shut_down}");
    }
}

// ---------------------------------------------------------------- the wait

#[tokio::test]
async fn a_cancelled_wait_leaves_nothing_locked() {
    let path = temp_file("lock-cancelled");
    let first = take(&path).unwrap();
    let waiting = tokio::time::timeout(SHORT.limit, wait(&path, LONG));
    assert!(waiting.await.is_err());
    drop(first);
    let second = take(&path).unwrap();
    let mut waiting = Box::pin(builder(&path).build_within(LONG));
    assert!((&mut waiting).now_or_never().is_none());
    drop(second);
    drop(waiting);
    take(&path).unwrap();
}

#[tokio::test(start_paused = true)]
async fn the_wait_is_30_seconds_with_a_look_every_quarter_and_one_warning() {
    let path = temp_file("lock-30");
    let (lines, _logs) = log_lines();
    let first = take(&path).unwrap();
    let begun = Instant::now();
    in_use(builder(&path).build_async().await, &path);
    assert_eq!(begun.elapsed().as_secs(), 30);
    let logged = std::mem::take(&mut *lines.0.lock().unwrap());
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(logged[0].starts_with("WARN"), "{logged:?}");

    let begun = Instant::now();
    let freed = async {
        tokio::time::sleep(Duration::from_millis(10_100)).await;
        drop(first);
    };
    let (second, ()) = tokio::join!(builder(&path).build_async(), freed);
    second.unwrap();
    let waited = begun.elapsed();
    assert!(waited < Duration::from_millis(10_300), "{waited:?}");
    let logged = std::mem::take(&mut *lines.0.lock().unwrap());
    assert_eq!(logged.len(), 2, "{logged:?}");
    assert!(logged[0].starts_with("WARN") && logged[1].starts_with("INFO"));
    let dir = path.parent().unwrap().to_str().unwrap();
    assert!(logged.iter().all(|line| !line.contains(dir)), "{logged:?}");

    // A free file is not waited for, and nothing is said.
    builder(&path)
        .build_async()
        .now_or_never()
        .unwrap()
        .unwrap();
    assert!(lines.0.lock().unwrap().is_empty());
}

// ---------------------------------------------------------------- the lock file

#[tokio::test]
async fn without_locks_in_the_file_system_the_relay_starts_with_one_warning() {
    let unsupported = |_: &File| Err(TryLockError::Error(ErrorKind::Unsupported.into()));
    let path = temp_file("lock-unsupported");
    let (lines, _logs) = log_lines();
    let first: StateLock = wait_with(&path, SHORT, unsupported).await.unwrap();
    assert_eq!(lines.0.lock().unwrap().len(), 1);
    // As before there were locks: nothing stops a second one.
    let second = wait_with(&path, SHORT, unsupported).await.unwrap();
    let logged = lines.0.lock().unwrap().clone();
    assert_eq!(logged.len(), 2, "{logged:?}");
    let dir = path.parent().unwrap().to_str().unwrap();
    for line in logged {
        assert!(line.starts_with("WARN") && !line.contains(dir), "{line}");
    }
    drop((first, second));

    // Any other failure of the lock is not taken for that.
    let broken = |_: &File| Err(TryLockError::Error(ErrorKind::TimedOut.into()));
    let error = wait_with(&path, SHORT, broken).await.unwrap_err();
    assert!(matches!(error, LockError::Failed(_)), "{error:?}");
}

/// What `flock` answers on network file systems, by the kernel's code and flock(2): no
/// such disk is at hand.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn a_busy_smb_file_is_waited_for_and_the_other_errors_stop_the_start() {
    // SMB on Linux says EACCES for a file another client has locked.
    let path = temp_file("lock-errno");
    let (lines, _logs) = log_lines();
    let begun = std::time::Instant::now();
    let busy = |_: &File| Err(TryLockError::Error(io::Error::from_raw_os_error(13)));
    let result = wait_with(&path, SHORT, busy).await;
    assert!(matches!(result, Err(LockError::InUse)), "{result:?}");
    assert!(begun.elapsed() >= SHORT.limit);
    let logged = std::mem::take(&mut *lines.0.lock().unwrap());
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(logged[0].contains("waiting"), "{logged:?}");

    /// NFS, a lock file opened read-only: it locks only a file opened for writing.
    fn bad_handle(_: &File) -> Result<(), TryLockError> {
        Err(TryLockError::Error(io::Error::from_raw_os_error(9)))
    }
    /// EINVAL.
    fn invalid(_: &File) -> Result<(), TryLockError> {
        Err(TryLockError::Error(io::Error::from_raw_os_error(22)))
    }
    /// EPERM: not the answer of a busy file.
    fn not_permitted(_: &File) -> Result<(), TryLockError> {
        Err(TryLockError::Error(io::Error::from_raw_os_error(1)))
    }
    let cases: [(&str, super::super::lock::TryLock); 3] = [
        ("EBADF", bad_handle),
        ("EINVAL", invalid),
        ("EPERM", not_permitted),
    ];
    for (name, try_lock) in cases {
        let failed = wait_with(&path, LONG, try_lock).now_or_never();
        let failed = failed.unwrap_or_else(|| panic!("{name} is waited for"));
        assert!(matches!(failed, Err(LockError::Failed(_))), "{name}");
        assert!(lines.0.lock().unwrap().is_empty(), "{name}");
    }
}

/// `ENOLCK`: NFS without a lock service has no locks, as in go-monobank-sdk.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn a_missing_lock_service_is_a_file_system_without_locks() {
    let path = temp_file("lock-enolck");
    let (lines, _logs) = log_lines();
    let none = |_: &File| {
        let code = if cfg!(target_os = "macos") { 77 } else { 37 };
        Err(TryLockError::Error(io::Error::from_raw_os_error(code)))
    };
    wait_with(&path, SHORT, none).await.unwrap();
    let logged = lines.0.lock().unwrap().clone();
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(logged[0].starts_with("WARN"), "{logged:?}");
}

/// Somebody has the lock file open and shares it with nobody.
#[cfg(windows)]
#[tokio::test]
async fn a_lock_file_that_is_not_shared_is_busy() {
    use std::os::windows::fs::OpenOptionsExt as _;
    let path = temp_file("lock-unshared");
    let mut options = File::options();
    options
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0);
    let alone = options.open(lock_file(&path)).unwrap();
    in_use(builder(&path).build(), &path);
    in_use(builder(&path).build_within(SHORT).await, &path);
    drop(alone);
    builder(&path).build().unwrap();
}

/// A lock beside a state file that is not there yet would not be held once it is.
#[tokio::test]
async fn a_missing_directory_is_an_error() {
    let beside = temp_file("lock-no-directory");
    let path = beside.parent().unwrap().join("new").join("state.json");
    let (lines, _logs) = log_lines();
    for error in [
        builder(&path).build().unwrap_err(),
        builder(&path).build_within(LONG).await.unwrap_err(),
    ] {
        assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
        let text = error.to_string();
        assert!(text.contains("directory does not exist"), "{text}");
        let dir = path.parent().unwrap().to_str().unwrap();
        assert!(!text.contains(dir), "{text}");
    }
    assert!(lines.0.lock().unwrap().is_empty());
    std::fs::create_dir(path.parent().unwrap()).unwrap();
    builder(&path).build().unwrap();
}

/// A file where a directory should be is the same error, however the path is written
/// (Windows takes `/` too), and the SDK makes no directory.
#[tokio::test]
async fn a_file_in_the_place_of_the_directory_is_the_same_error() {
    let beside = temp_file("lock-not-a-directory");
    let dir = beside.parent().unwrap();
    std::fs::write(dir.join("file"), "kept").unwrap();
    let (lines, _logs) = log_lines();
    let text = dir.to_str().unwrap();
    let mut paths: Vec<PathBuf> = [
        "file/state.json",
        "file/",
        "file/sub/state.json",
        "new/state.json",
        "new/",
    ]
    .iter()
    .map(|end| format!("{text}/{end}").into())
    .collect();
    paths.push(dir.join("file").join("state.json"));
    for path in paths {
        for error in [
            builder(&path).build().unwrap_err(),
            builder(&path).build_within(LONG).await.unwrap_err(),
        ] {
            assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
            let error = error.to_string();
            assert!(
                error.contains("directory does not exist"),
                "{path:?}: {error}"
            );
            assert!(!error.contains(text), "{error}");
        }
    }
    assert!(lines.0.lock().unwrap().is_empty());
    assert!(!dir.join("new").exists());
    assert_eq!(std::fs::read(dir.join("file")).unwrap(), b"kept");
}

#[test]
fn the_future_of_build_async_is_send() {
    fn send(_: impl Send) {}
    send(builder(Path::new("state.json")).build_async());
}

#[tokio::test]
async fn a_try_a_signal_interrupts_is_made_again() {
    static TRIES: AtomicUsize = AtomicUsize::new(0);
    let path = temp_file("lock-interrupted");
    let interrupted = |file: &File| match TRIES.fetch_add(1, Ordering::SeqCst) {
        0 => Err(TryLockError::Error(ErrorKind::Interrupted.into())),
        _ => file.try_lock(),
    };
    let lock = wait_with(&path, SHORT, interrupted).now_or_never();
    let _lock = lock.unwrap().unwrap();
    assert!(matches!(take(&path), Err(LockError::InUse)));
}

#[tokio::test]
async fn a_lock_file_left_behind_blocks_nobody_and_is_kept() {
    let path = temp_file("lock-left");
    let left = lock_file(&path);
    std::fs::write(&left, "left").unwrap();
    #[cfg(unix)]
    set_mode(&left, 0o666);
    let first = builder(&path).build().unwrap();
    in_use(builder(&path).build(), &path);
    drop(first);
    assert_eq!(std::fs::read(&left).unwrap(), b"left");
    #[cfg(unix)]
    assert_eq!(mode(&left), 0o666, "set only when it is created");
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Permissions do not hold root, whom some containers run tests as.
#[cfg(unix)]
fn is_root(dir: &Path) -> bool {
    let probe = dir.join("probe");
    std::fs::write(&probe, "").unwrap();
    set_mode(&probe, 0);
    File::open(&probe).is_ok()
}

#[cfg(unix)]
#[tokio::test]
async fn a_new_lock_file_is_private_and_a_symlink_is_followed() {
    let path = temp_file("lock-private");
    drop(builder(&path).build().unwrap());
    let lock = lock_file(&path);
    assert_eq!(mode(&lock), 0o600);

    std::fs::remove_file(&lock).unwrap();
    let elsewhere = path.with_file_name("elsewhere");
    std::os::unix::fs::symlink(&elsewhere, &lock).unwrap();
    let _first = builder(&path).build().unwrap();
    let file = File::open(&elsewhere).unwrap();
    assert!(matches!(file.try_lock(), Err(TryLockError::WouldBlock)));
}

#[cfg(unix)]
#[tokio::test]
async fn a_lock_file_that_cannot_be_created_is_one_warning() {
    let path = temp_file("lock-read-only");
    let dir = path.parent().unwrap();
    if is_root(dir) {
        return;
    }
    std::fs::write(&path, r#"{"version":1,"keys":[]}"#).unwrap();
    set_mode(&path, 0o400);
    set_mode(dir, 0o500);
    let (lines, logs) = log_lines();
    let built = builder(&path).build_async().await;
    drop(logs);
    set_mode(dir, 0o700);
    built.unwrap();
    assert!(!lock_file(&path).exists());
    let logged = lines.0.lock().unwrap().clone();
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(logged[0].starts_with("WARN"), "{logged:?}");
    assert!(!logged[0].contains(dir.to_str().unwrap()), "{logged:?}");
}

/// The widest way comes first: a network file system may ask for more than a local one.
#[test]
fn the_lock_file_is_opened_for_reading_and_writing() {
    use std::io::{Read as _, Seek as _};
    let lock = lock_file(&temp_file("lock-modes"));
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    for name in ["new", "old"] {
        let mut file = open(&lock).unwrap().unwrap();
        file.write_all(name.as_bytes()).unwrap();
        file.rewind().unwrap();
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        assert_eq!(text, name);
    }
    std::fs::remove_dir_all(lock.parent().unwrap()).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn a_lock_file_that_can_only_be_read_is_locked_and_one_that_cannot_be_is_an_error() {
    let path = temp_file("lock-denied");
    if is_root(path.parent().unwrap()) {
        return;
    }
    let lock = lock_file(&path);
    std::fs::write(&lock, "").unwrap();
    set_mode(&lock, 0o400);
    let first = builder(&path).build().unwrap();
    in_use(builder(&path).build(), &path);
    drop(first);

    set_mode(&lock, 0o200);
    drop(builder(&path).build().unwrap());

    set_mode(&lock, 0);
    let error = builder(&path).build().unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
    let text = error.to_string();
    assert!(text.contains("lock file"), "{text}");
    assert!(!text.contains(path.to_str().unwrap()), "{text}");
}

/// The file behind the link may appear later, so this is not "nothing to lock".
#[cfg(unix)]
#[tokio::test]
async fn a_dangling_link_that_cannot_be_followed_to_a_new_file_is_an_error() {
    let path = temp_file("lock-dangling");
    let dir = path.parent().unwrap();
    if is_root(dir) {
        return;
    }
    std::os::unix::fs::symlink(dir.join("later"), lock_file(&path)).unwrap();
    set_mode(dir, 0o500);
    let built = builder(&path).build();
    set_mode(dir, 0o700);
    let error = built.unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
    let text = error.to_string();
    assert!(text.contains("lock file"), "{text}");
    assert!(!text.contains(path.to_str().unwrap()), "{text}");
}

/// Opening a pipe for reading waits for a writer, so it is not opened at all.
#[cfg(unix)]
#[test]
fn a_lock_file_that_is_not_a_regular_file_is_an_error_at_once() {
    let path = temp_file("lock-pipe");
    let lock = lock_file(&path);
    let pipe = path.with_file_name("pipe");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    set_mode(&pipe, 0o400);
    let directory = path.with_file_name("directory");
    std::fs::create_dir(&directory).unwrap();
    for target in [pipe, directory, PathBuf::from("/dev/null")] {
        std::os::unix::fs::symlink(&target, &lock).unwrap();
        let (told, answer) = std::sync::mpsc::channel();
        // Not joined: without the check it never ends.
        let path = path.to_path_buf();
        std::thread::spawn(move || told.send(take(&path)));
        let error = answer
            .recv_timeout(Duration::from_secs(20))
            .unwrap_or_else(|_| panic!("{}: opening it hangs", target.display()))
            .unwrap_err();
        assert!(
            matches!(&error, LockError::Failed(why) if why.0.contains("not a regular file")),
            "{}: {error:?}",
            target.display()
        );
        std::fs::remove_file(&lock).unwrap();
    }
}
