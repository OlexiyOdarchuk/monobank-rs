//! The lock of the state file: one relay at a time has it. The system's lock on a
//! neighbour file, `<state file>.lock`, because the state file itself is replaced by
//! every save. It ends with the process, however that ends, so a lock file left behind
//! blocks nobody. The file is never deleted: a third relay could lock a new one while
//! the second still holds the old.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::time::Instant;

use super::state::LoadError;

/// How long a relay waits for the one that has the state file, and how often it looks.
#[derive(Clone, Copy)]
pub(crate) struct Patience {
    pub(crate) limit: Duration,
    pub(crate) every: Duration,
}

impl Patience {
    /// Agreed with go-monobank-sdk (maintainer, 2026-12-31).
    pub(crate) const DEFAULT: Self = Self {
        limit: Duration::from_secs(30),
        every: Duration::from_millis(250),
    };
}

/// The right to read and write the state file. Released when dropped.
#[derive(Debug)]
pub(crate) struct StateLock {
    /// `None`: there is nothing to lock here, which has been logged.
    file: Option<File>,
}

impl Drop for StateLock {
    fn drop(&mut self) {
        if let Some(file) = &self.file {
            // Closing alone is not enough while a child process being started still has
            // a copy of the handle.
            let _ = file.unlock();
        }
    }
}

/// Why there is no lock.
#[derive(Debug)]
pub(super) enum LockError {
    /// Another relay has it.
    InUse,
    /// Says what is wrong, never the path.
    Failed(LoadError),
}

/// [`File::try_lock`]; a parameter so tests can have a file system without locks.
pub(super) type TryLock = fn(&File) -> Result<(), TryLockError>;

/// Takes the lock of the state file at `path` if it is free.
pub(super) fn take(path: &Path) -> Result<StateLock, LockError> {
    look(path, File::try_lock)?.ok_or(LockError::InUse)
}

/// Takes the lock of the state file at `path`, waiting for the relay that has it.
/// Without a tokio runtime, as [`take`]. Dropping the future leaves nothing locked.
pub(super) async fn wait(path: &Path, patience: Patience) -> Result<StateLock, LockError> {
    wait_with(path, patience, File::try_lock).await
}

pub(super) async fn wait_with(
    path: &Path,
    patience: Patience,
    try_lock: TryLock,
) -> Result<StateLock, LockError> {
    if let Some(lock) = look(path, try_lock)? {
        return Ok(lock);
    }
    if Handle::try_current().is_err() {
        return Err(LockError::InUse);
    }
    tracing::warn!(
        limit_secs = patience.limit.as_secs(),
        "monobank relay: another relay uses the state file; waiting for it to stop"
    );
    let start = Instant::now();
    loop {
        let left = patience.limit.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Err(LockError::InUse);
        }
        tokio::time::sleep(left.min(patience.every)).await;
        if let Some(lock) = look(path, try_lock)? {
            tracing::info!("monobank relay: the state file is free; starting");
            return Ok(lock);
        }
    }
}

/// One try: `None` while another relay has the lock.
fn look(path: &Path, try_lock: TryLock) -> Result<Option<StateLock>, LockError> {
    let file = match open(&lock_path(path)) {
        Ok(file) => file,
        Err(error) if is_not_shared(&error) => return Ok(None),
        // Going on without the lock would last after somebody made the directory.
        // `NotADirectory`: a file stands in its place, which Windows calls `NotFound`.
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Err(LockError::Failed(LoadError(
                "its directory does not exist".to_owned(),
            )));
        }
        Err(error) => return Err(failed("opened", &error)),
    };
    let Some(file) = file else {
        tracing::warn!(
            "monobank relay: the lock file of the state file cannot be created; starting \
             without it, so make sure that no other process uses this state file"
        );
        return Ok(Some(StateLock { file: None }));
    };
    loop {
        return match try_lock(&file) {
            Ok(()) => Ok(Some(StateLock { file: Some(file) })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) if error.kind() == ErrorKind::Interrupted => continue,
            Err(TryLockError::Error(error)) if is_busy(&error) => Ok(None),
            Err(TryLockError::Error(error)) if has_no_locks(&error) => {
                tracing::warn!(
                    "monobank relay: the file system of the state file has no locks; starting \
                     without one, so make sure that no other process uses this state file"
                );
                Ok(Some(StateLock { file: None }))
            }
            // Another relay may have the file, so nothing else lets this one go on.
            Err(TryLockError::Error(error)) if is_read_only_handle(&error) => {
                Err(LockError::Failed(LoadError(
                    "it can only be opened for reading, and its file system locks only a \
                     file opened for writing"
                        .to_owned(),
                )))
            }
            Err(TryLockError::Error(error)) => Err(failed("locked", &error)),
        };
    }
}

fn failed(what: &str, error: &io::Error) -> LockError {
    // An error of this module says what is wrong itself; the system's may name the path.
    let why = error
        .get_ref()
        .map_or_else(|| error.kind().to_string(), ToString::to_string);
    LockError::Failed(LoadError(format!("it cannot be {what}: {why}")))
}

/// Opens the lock file, or creates it readable by its owner only. `None`: nothing at all
/// is there and it may not be created, so no relay can hold it. `NotFound`: neither is its
/// directory.
pub(super) fn open(path: &Path) -> io::Result<Option<File>> {
    if let Some(file) = open_existing(path)? {
        return Ok(Some(file));
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if is_denied(&error) => match std::fs::symlink_metadata(path) {
            Err(gone) if gone.kind() == ErrorKind::NotFound => Ok(None),
            Err(unknown) => Err(unknown),
            // Another relay may have created it meanwhile. A link to nothing is an error: the
            // file behind it may appear later.
            Ok(_) => open_existing(path)?.map(Some).ok_or(error),
        },
        Err(error) => Err(error),
    }
}

/// Opens the lock file as this user may. Each way is enough for a lock on a local disk;
/// NFS wants a file opened for writing, so reading only comes last. Anything but a regular
/// file is refused before it is opened: opening a pipe for reading waits for a writer.
fn open_existing(path: &Path) -> io::Result<Option<File>> {
    if std::fs::metadata(path).is_ok_and(|found| !found.is_file()) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "it is not a regular file",
        ));
    }
    let mut denied = None;
    for (read, write) in [(true, true), (false, true), (true, false)] {
        match OpenOptions::new().read(read).write(write).open(path) {
            Ok(file) => return Ok(Some(file)),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) if is_denied(&error) => denied = Some(error),
            Err(error) => return Err(error),
        }
    }
    denied.map_or(Ok(None), Err)
}

fn is_denied(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
    )
}

/// `EACCES`: SMB on Linux says so, not `EWOULDBLOCK`, of a file another client has locked.
/// `EPERM`, the same kind in `std`, is not that.
fn is_busy(error: &io::Error) -> bool {
    cfg!(unix) && error.raw_os_error() == Some(13)
}

/// `EBADF`: NFS on Linux gives an exclusive lock only to a file opened for writing.
fn is_read_only_handle(error: &io::Error) -> bool {
    cfg!(unix) && error.raw_os_error() == Some(9)
}

/// Whether `error` says that there are no locks here at all.
fn has_no_locks(error: &io::Error) -> bool {
    // ENOLCK: NFS without a lock service. ERROR_INVALID_FUNCTION: a Windows file system
    // without locks. `std` has no kind for either.
    let code = if cfg!(windows) {
        1
    } else if cfg!(any(target_os = "linux", target_os = "android")) {
        37
    } else {
        // macOS and the BSDs.
        77
    };
    error.kind() == ErrorKind::Unsupported || error.raw_os_error() == Some(code)
}

/// `ERROR_SHARING_VIOLATION` of opening the lock file: somebody has it open and shares it
/// with nobody.
fn is_not_shared(error: &io::Error) -> bool {
    cfg!(windows) && error.raw_os_error() == Some(32)
}

/// `<state file>.lock`.
fn lock_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".lock");
    PathBuf::from(name)
}
