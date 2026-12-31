//! The state file of the relay's HTTP API: its keys and the targets registered over HTTP,
//! as JSON written atomically with mode 0600. The format is private to this crate
//! (go-monobank-sdk has its own).

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use super::super::Registration;
use super::super::filter::Filter;
use super::keys::{KeyId, KeyMeta, MAX_EXPIRY, MAX_KEY_NAME, MAX_KEY_TARGETS, StoredKey};

/// The version of the file's format.
const STATE_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StateFile {
    version: u32,
    keys: Vec<StateKey>,
    /// With their full URLs: keep the file as a secret.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    targets: Vec<StoredTarget>,
}

/// A target registered over HTTP, or adopted, in the file; with its counters, also a
/// target in the API's answers. A static target is never in the file.
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct StoredTarget {
    pub(super) id: String,
    pub(super) url: String,
    pub(super) filter: Filter,
    pub(super) owner: String,
    /// Not part of the protocol: left out of the API's answers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) slot: bool,
    pub(super) paused: bool,
    pub(super) created_at: i64,
    pub(super) last_success_at: Option<i64>,
    pub(super) failing_since: Option<i64>,
}

impl StoredTarget {
    pub(super) fn of(registration: &Registration) -> Self {
        let (last_success, failing_since) = registration.target.health();
        Self {
            id: registration.target.id().as_str().to_owned(),
            url: registration.target.url().raw().to_owned(),
            filter: registration.filter.clone(),
            owner: registration.owner.as_str().to_owned(),
            slot: registration.slot,
            paused: registration.paused,
            created_at: registration.created,
            last_success_at: last_success,
            // A change after which failures count anew.
            failing_since: failing_since.filter(|_| !registration.recovered),
        }
    }
}

impl std::fmt::Debug for StoredTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredTarget")
            .field("id", &self.id)
            .field("owner", &self.owner)
            .finish_non_exhaustive()
    }
}

/// A key in the file: its SHA-256, never the key itself.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct StateKey {
    pub(super) id: String,
    pub(super) sha256: String,
    pub(super) name: String,
    pub(super) scope: Filter,
    pub(super) max_targets: u32,
    /// `None`: the field is not there, which is refused: a key that lost its expiry must
    /// not become one that never expires. `Some(None)`: `null`, never.
    #[serde(default, deserialize_with = "present")]
    pub(super) expires_at: Option<Option<i64>>,
    pub(super) created_at: i64,
    pub(super) last_used_at: Option<i64>,
}

/// A field that is there, `null` or not.
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Option<i64>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

/// Why the state file could not be read. Says what is wrong, never the path or the
/// file's content.
#[derive(Debug)]
pub(super) struct LoadError(pub(super) String);

/// Why a write failed.
#[derive(Debug)]
pub(super) enum WriteError {
    /// The file is as it was.
    Failed(io::Error),
    /// The new file is in place, but its directory could not be synced: it might not
    /// outlive a power loss.
    Unsynced(io::Error),
}

/// Replaces the state file; a field so tests can make it fail or slow it down.
pub(super) type Writer = Arc<dyn Fn(&Path, &[u8]) -> Result<(), WriteError> + Send + Sync>;

pub(super) fn atomic_writer() -> Writer {
    Arc::new(write_atomic)
}

pub(super) fn encode(keys: Vec<StateKey>, targets: Vec<StoredTarget>) -> io::Result<Vec<u8>> {
    serde_json::to_vec_pretty(&StateFile {
        version: STATE_VERSION,
        keys,
        targets,
    })
    .map_err(io::Error::other)
}

/// The start of the names of `path`'s temporary files: tied to the state file, so
/// relays with state files in one directory never touch each other's.
fn temp_prefix(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    format!(".{name}.tmp-")
}

fn directory(path: &Path) -> PathBuf {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// What the state file holds.
pub(super) type Loaded = (HashMap<KeyId, StoredKey>, Vec<StoredTarget>);

/// Reads the keys and targets from `path`, `now` in unix seconds. A file that does not
/// exist is no keys. A file others may read or write is made 0600; temporary files an
/// interrupted write left are removed; expired keys are dropped, and their targets with
/// them (the file loses them at its next write). The targets are checked by the caller.
pub(super) fn load(path: &Path, now: i64) -> Result<Loaded, LoadError> {
    remove_stale_temps(path);
    restrict(path)?;
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((HashMap::new(), Vec::new()));
        }
        Err(error) => return Err(LoadError(format!("it cannot be read: {}", error.kind()))),
    };
    // serde's message may quote the file, so it is dropped and the field looked for.
    let file: StateFile =
        serde_json::from_slice(&data).map_err(|_| LoadError(what_is_wrong(&data)))?;
    if let Some(why) = other_version(file.version) {
        return Err(LoadError(why));
    }
    let mut keys = HashMap::with_capacity(file.keys.len());
    for (n, key) in file.keys.into_iter().enumerate() {
        let (id, stored) = key
            .into_stored()
            .map_err(|why| LoadError(format!("key {n}: {why}")))?;
        if keys.insert(id, stored).is_some() {
            return Err(LoadError(format!("key {n}: the id appears twice")));
        }
    }
    let expired: Vec<KeyId> = keys
        .iter()
        .filter(|(_, key)| key.expired(now))
        .map(|(id, _)| id.clone())
        .collect();
    let mut targets = file.targets;
    for id in expired {
        keys.remove(&id);
        targets.retain(|target| target.owner != id.as_str());
    }
    Ok((keys, targets))
}

/// A field of the file: its name, whether it must be there, and whether a value of it can
/// be read.
type Field = (&'static str, bool, fn(&Value) -> bool);

fn other_version(version: u32) -> Option<String> {
    (version != STATE_VERSION).then(|| format!("version {version} is not {STATE_VERSION}"))
}

fn reads<T: DeserializeOwned>(value: &Value) -> bool {
    T::deserialize(value).is_ok()
}

const FILE_FIELDS: &[Field] = &[
    ("version", true, reads::<u32>),
    ("keys", true, Value::is_array),
    ("targets", false, Value::is_array),
];

/// Those of [`StateKey`].
const KEY_FIELDS: &[Field] = &[
    ("id", true, reads::<String>),
    ("sha256", true, reads::<String>),
    ("name", true, reads::<String>),
    ("scope", true, reads::<Filter>),
    ("maxTargets", true, reads::<u32>),
    ("expiresAt", true, reads::<Option<i64>>),
    ("createdAt", true, reads::<i64>),
    ("lastUsedAt", false, reads::<Option<i64>>),
];

/// Those of [`StoredTarget`].
const TARGET_FIELDS: &[Field] = &[
    ("id", true, reads::<String>),
    ("url", true, reads::<String>),
    ("filter", true, reads::<Filter>),
    ("owner", true, reads::<String>),
    ("slot", false, reads::<bool>),
    ("paused", true, reads::<bool>),
    ("createdAt", true, reads::<i64>),
    ("lastSuccessAt", false, reads::<Option<i64>>),
    ("failingSince", false, reads::<Option<i64>>),
];

/// Why a file that is not a [`StateFile`] is not one: the first field that is missing or
/// cannot be read, and where it is. Never anything of what the file holds, the name of a
/// field this version does not know included.
fn what_is_wrong(data: &[u8]) -> String {
    let Ok(file) = serde_json::from_slice::<Value>(data) else {
        return "it is not JSON".to_owned();
    };
    let Value::Object(file) = file else {
        return "it is not a JSON object".to_owned();
    };
    // First: another version may have other fields.
    let version = file.get("version").and_then(|v| u32::deserialize(v).ok());
    if let Some(why) = version.and_then(other_version) {
        return why;
    }
    if let Some(why) = wrong_field(&file, FILE_FIELDS) {
        return why;
    }
    for (list, one, fields) in [
        ("keys", "key", KEY_FIELDS),
        ("targets", "target", TARGET_FIELDS),
    ] {
        let rows = file.get(list).and_then(Value::as_array);
        for (n, row) in rows.into_iter().flatten().enumerate() {
            let why = match row {
                Value::Object(row) => wrong_field(row, fields),
                _ => Some("it is not a JSON object".to_owned()),
            };
            if let Some(why) = why {
                return format!("{one} {n}: {why}");
            }
        }
    }
    // `Value` keeps the last of two fields with one name, which the file may not have.
    "a field appears twice, or it is not of this version".to_owned()
}

fn wrong_field(object: &Map<String, Value>, fields: &[Field]) -> Option<String> {
    for (name, required, readable) in fields {
        match object.get(*name) {
            None if *required => return Some(format!("the field \"{name}\" is missing")),
            Some(value) if !readable(value) => {
                return Some(format!("the field \"{name}\" cannot be read"));
            }
            _ => {}
        }
    }
    object
        .keys()
        .any(|key| fields.iter().all(|(name, ..)| name != key))
        .then(|| "it has a field this version does not know".to_owned())
}

impl StateKey {
    fn into_stored(self) -> Result<(KeyId, StoredKey), Cow<'static, str>> {
        let id = KeyId::parse(&self.id).ok_or("the field \"id\" is not a key id")?;
        let digest = unhex(&self.sha256).ok_or("the field \"sha256\" is not a SHA-256 in hex")?;
        if self.name.len() > MAX_KEY_NAME {
            return Err("the field \"name\" is longer than 256 bytes".into());
        }
        if !(1..=MAX_KEY_TARGETS).contains(&self.max_targets) {
            return Err("the field \"maxTargets\" is out of range".into());
        }
        let Some(expires_at) = self.expires_at else {
            return Err(format!("key {id}: the field \"expiresAt\" is missing").into());
        };
        // Older versions took an expiry up to the end of the year 9999.
        let expires_at = expires_at.map(|at| at.min(MAX_EXPIRY));
        let in_range = |s: i64| (0..=MAX_EXPIRY).contains(&s);
        let time_out_of_range = if !in_range(self.created_at) {
            Some("createdAt")
        } else if !expires_at.is_none_or(in_range) {
            Some("expiresAt")
        } else if !self.last_used_at.is_none_or(|s| in_range(s) && s != 0) {
            Some("lastUsedAt")
        } else {
            None
        };
        if let Some(field) = time_out_of_range {
            return Err(format!("the field \"{field}\" is out of range").into());
        }
        // `scope` was read by `Filter`'s `Deserialize`, which checks it.
        Ok((
            id,
            StoredKey {
                digest,
                created_at: self.created_at,
                meta: KeyMeta {
                    name: self.name,
                    scope: self.scope,
                    max_targets: self.max_targets,
                    expires_at,
                },
                last_used: Mutex::new(self.last_used_at),
            },
        ))
    }
}

fn unhex(text: &str) -> Option<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut digest = [0_u8; 32];
    let (pairs, _) = bytes.as_chunks::<2>();
    for (out, pair) in digest.iter_mut().zip(pairs) {
        let pair = std::str::from_utf8(pair).ok()?;
        // `from_str_radix` takes a sign; a digest has none.
        if !pair.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        *out = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(digest)
}

/// Removes temporary files a write of `path` left when the process stopped in the
/// middle of it.
fn remove_stale_temps(path: &Path) {
    let Ok(entries) = fs::read_dir(directory(path)) else {
        return;
    };
    let prefix = temp_prefix(path);
    for entry in entries.flatten() {
        let is_file = entry.file_type().is_ok_and(|t| t.is_file());
        if is_file && entry.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Makes a state file that others may read or write 0600.
#[cfg(unix)]
fn restrict(path: &Path) -> Result<(), LoadError> {
    use std::os::unix::fs::PermissionsExt as _;
    let Ok(meta) = fs::metadata(path) else {
        return Ok(());
    };
    if meta.is_file() && meta.permissions().mode() & 0o077 != 0 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|error| {
            LoadError(format!(
                "it cannot be made readable by its owner only: {}",
                error.kind()
            ))
        })?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn restrict(_path: &Path) -> Result<(), LoadError> {
    Ok(())
}

/// Replaces `path` with `data`: the file at `path` is either the old one or the new
/// one, never a part.
fn write_atomic(path: &Path, data: &[u8]) -> Result<(), WriteError> {
    let dir = directory(path);
    let mut suffix = [0_u8; 8];
    getrandom::fill(&mut suffix).map_err(|_| {
        WriteError::Failed(io::Error::other(
            "the system's random number generator failed",
        ))
    })?;
    let temp = dir.join(format!(
        "{}{}",
        temp_prefix(path),
        super::super::super::event::hex(&suffix)
    ));
    let written = write_new(&temp, data).and_then(|()| fs::rename(&temp, path));
    if let Err(error) = written {
        let _ = fs::remove_file(&temp);
        return Err(WriteError::Failed(error));
    }
    sync_directory(&dir).map_err(WriteError::Unsynced)
}

fn write_new(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    // The mode above is filtered by the umask; this states it, whatever the umask.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(data)?;
    file.sync_all()
}

/// Makes the rename durable. A directory that cannot be opened cannot be synced; the
/// file is in place all the same.
#[cfg(unix)]
fn sync_directory(dir: &Path) -> io::Result<()> {
    match fs::File::open(dir) {
        Ok(dir) => dir.sync_all(),
        Err(_) => Ok(()),
    }
}

#[cfg(not(unix))]
fn sync_directory(_dir: &Path) -> io::Result<()> {
    Ok(())
}
