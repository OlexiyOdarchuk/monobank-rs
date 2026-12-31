//! The clients made from files: the corporate key and the Open Banking certificate.
//!
//! Read when the client is first asked for (the boot asks for each one that is set), so
//! a wrong file stops the app's start. Every error names the variable and the path,
//! which the user typed, and says why; none quotes a byte of the file: the SDK's errors
//! for a key or a certificate never do either.
//!
//! A key file that group or others can read is a warning, not an error (on Unix; other
//! systems have no such mode to check): the app starts, and the log names the variable and
//! the mode, never the file.
//!
//! A relative path is relative to the app's base path (`APP_BASE_PATH`, the directory
//! the app starts from), as laravel-rust reads its own files; the provider joins it
//! before it gets here, so these functions take the path to open.

#[cfg(any(feature = "corporate", feature = "openbanking"))]
use std::path::Path;
#[cfg(feature = "openbanking")]
use std::path::PathBuf;

#[cfg(any(feature = "corporate", feature = "openbanking"))]
use zeroize::Zeroizing;

/// A certificate file the variable points to: see [`read`].
#[cfg(feature = "openbanking")]
fn read_pem(variable: &str, path: &Path) -> Result<Zeroizing<String>, String> {
    read(variable, path, false)
}

/// A private key file the variable points to: see [`read`]; also warns when other users
/// can read it.
#[cfg(any(feature = "corporate", feature = "openbanking"))]
fn read_key(variable: &str, path: &Path) -> Result<Zeroizing<String>, String> {
    read(variable, path, true)
}

/// Reads a PEM file the variable points to, and says which variable and path when it
/// cannot. The buffer the bytes come in is wiped when it is dropped, and so is the text.
#[cfg(any(feature = "corporate", feature = "openbanking"))]
fn read(variable: &str, path: &Path, is_key: bool) -> Result<Zeroizing<String>, String> {
    use std::io::Read as _;

    // Only the kind of error goes into the message (`entity not found`,
    // `permission denied`), never the file's content.
    let cannot_read = |error: std::io::Error| {
        format!(
            "{variable}: cannot read the file `{}` ({})",
            path.display(),
            error.kind()
        )
    };
    let mut file = std::fs::File::open(path).map_err(cannot_read)?;
    if is_key {
        // The mode of the file that is read, not of the path a moment before.
        warn_if_readable_by_others(variable, &file);
    }
    // One byte more than the file holds, so `read_to_end` does not grow the buffer, which
    // would leave a copy of the key in the old allocation, unwiped.
    let size = file
        .metadata()
        .ok()
        .and_then(|metadata| usize::try_from(metadata.len()).ok())
        .unwrap_or(0);
    let mut bytes = Zeroizing::new(Vec::with_capacity(size.saturating_add(1)));
    file.read_to_end(&mut bytes).map_err(cannot_read)?;
    match std::str::from_utf8(&bytes) {
        Ok(text) => Ok(Zeroizing::new(text.to_owned())),
        // The error holds the offset of the bad byte, which says nothing worth showing.
        Err(_) => Err(format!(
            "{variable}: the file `{}` is not valid UTF-8 PEM",
            path.display()
        )),
    }
}

/// Warns when the key file can be read by its group or by everyone. It is not an error:
/// a deployment may share the file on purpose (a group that runs the app), and the file
/// is the user's to protect. The message names the variable and the mode, so it holds
/// nothing worth hiding.
#[cfg(all(unix, any(feature = "corporate", feature = "openbanking")))]
fn warn_if_readable_by_others(variable: &str, file: &std::fs::File) {
    use std::os::unix::fs::PermissionsExt as _;

    let Ok(metadata) = file.metadata() else {
        return;
    };
    // The permission bits only, not the file type bits that come with the mode.
    let mode = metadata.permissions().mode() & 0o777;
    // Read by the group (0o040) or by others (0o004).
    if mode & 0o044 != 0 {
        tracing::warn!(
            variable,
            "{variable}: the key file can be read by group or others (mode {mode:04o}); \
             restrict it with `chmod 600`, keep it outside `public/`, and do not commit it"
        );
    }
}

/// There is no mode to check on this system.
#[cfg(all(not(unix), any(feature = "corporate", feature = "openbanking")))]
fn warn_if_readable_by_others(_variable: &str, _file: &std::fs::File) {}

/// The company's key from `path`, and the client that signs with it.
#[cfg(feature = "corporate")]
pub(crate) fn corporate_client(
    path: &Path,
    agent: Option<&str>,
) -> Result<monobank::corporate::Client, String> {
    use crate::config::CORPORATE_KEY_FILE;
    use monobank::corporate::{Client, CorporateKey};

    let pem = read_key(CORPORATE_KEY_FILE, path)?;
    // `KeyError` never holds key material, so its text is safe to show.
    let key = CorporateKey::from_pem(&pem).map_err(|error| {
        format!(
            "{CORPORATE_KEY_FILE}: the file `{}` does not hold a usable key: {error}",
            path.display()
        )
    })?;
    let mut builder = Client::builder(key);
    if let Some(name) = agent {
        builder = builder.user_agent(name);
    }
    builder.build().map_err(|error| error.to_string())
}

/// Where the Open Banking client takes its identity from.
#[cfg(feature = "openbanking")]
#[derive(Clone, Debug)]
pub(crate) struct OpenBankingFiles {
    pub(crate) cert: PathBuf,
    pub(crate) key: PathBuf,
    /// `production` or `stage`; `None` is production. Checked by the config.
    pub(crate) environment: Option<String>,
    pub(crate) root: Option<PathBuf>,
}

/// The Open Banking client with the certificate and key of `files`, for its environment.
#[cfg(feature = "openbanking")]
pub(crate) fn openbanking_client(
    files: &OpenBankingFiles,
    agent: Option<&str>,
) -> Result<monobank::openbanking::Client, String> {
    use crate::config::{
        OPENBANKING_CERT_FILE, OPENBANKING_ENVIRONMENT, OPENBANKING_KEY_FILE,
        OPENBANKING_ROOT_CERT_FILE,
    };
    use monobank::Secret;
    use monobank::openbanking::{Client, Environment};

    let environment = match files.environment.as_deref() {
        None | Some("production") => Environment::Production,
        Some("stage") => Environment::Stage,
        // The config's check stops the start before this; a client the app builds
        // another way gets the same answer.
        Some(_) => {
            return Err(format!(
                "{OPENBANKING_ENVIRONMENT} must be production or stage"
            ));
        }
    };
    // Everything is read before anything is built, so the client is built once and the
    // key is copied once, into the `Secret` the client keeps.
    let cert = read_pem(OPENBANKING_CERT_FILE, &files.cert)?;
    let key = read_key(OPENBANKING_KEY_FILE, &files.key)?;
    let root = files
        .root
        .as_deref()
        .map(|path| read_pem(OPENBANKING_ROOT_CERT_FILE, path))
        .transpose()?;

    let mut builder = Client::builder(environment)
        .identity(String::clone(&cert), Secret::from(String::clone(&key)));
    if let Some(name) = agent {
        builder = builder.user_agent(name);
    }
    if let Some(root) = &root {
        builder = builder.trust_only_root_certificate(String::clone(root));
    }
    builder
        .build()
        .map_err(|error| match files.root.as_deref() {
            // The SDK's text says which of them it could not read.
            Some(root) => format!(
                "{OPENBANKING_CERT_FILE}, {OPENBANKING_KEY_FILE} and {OPENBANKING_ROOT_CERT_FILE}: \
             the files `{}`, `{}` and `{}` do not hold a usable certificate, key and root \
             certificate: {error}",
                files.cert.display(),
                files.key.display(),
                root.display()
            ),
            None => format!(
                "{OPENBANKING_CERT_FILE} and {OPENBANKING_KEY_FILE}: the files `{}` and `{}` \
             do not hold a usable certificate and key: {error}",
                files.cert.display(),
                files.key.display()
            ),
        })
}
