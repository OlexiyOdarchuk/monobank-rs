//! The clients made from files: the corporate key and the Open Banking certificate.
//!
//! Read when the client is first asked for (the boot asks for each one that is set), so
//! a wrong file stops the app's start. Every error names the variable and the path,
//! which the user typed, and says why; none quotes a byte of the file: the SDK's errors
//! for a key or a certificate never do either.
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

/// Reads a PEM file the variable points to, and says which variable and path when it
/// cannot. The buffer the bytes come in is wiped when it is dropped, and so is the text.
#[cfg(any(feature = "corporate", feature = "openbanking"))]
fn read_pem(variable: &str, path: &Path) -> Result<Zeroizing<String>, String> {
    let bytes = Zeroizing::new(std::fs::read(path).map_err(|error| {
        // Only the kind of error goes into the message (`entity not found`,
        // `permission denied`), never the file's content.
        format!(
            "{variable}: cannot read the file `{}` ({})",
            path.display(),
            error.kind()
        )
    })?);
    match std::str::from_utf8(&bytes) {
        Ok(text) => Ok(Zeroizing::new(text.to_owned())),
        // The error holds the offset of the bad byte, which says nothing worth showing.
        Err(_) => Err(format!(
            "{variable}: the file `{}` is not valid UTF-8 PEM",
            path.display()
        )),
    }
}

/// The company's key from `path`, and the client that signs with it.
#[cfg(feature = "corporate")]
pub(crate) fn corporate_client(path: &Path) -> Result<monobank::corporate::Client, String> {
    use crate::config::CORPORATE_KEY_FILE;
    use monobank::corporate::{Client, CorporateKey};

    let pem = read_pem(CORPORATE_KEY_FILE, path)?;
    // `KeyError` never holds key material, so its text is safe to show.
    let key = CorporateKey::from_pem(&pem).map_err(|error| {
        format!(
            "{CORPORATE_KEY_FILE}: the file `{}` does not hold a usable key: {error}",
            path.display()
        )
    })?;
    Ok(Client::new(key))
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
    let key = read_pem(OPENBANKING_KEY_FILE, &files.key)?;
    let root = files
        .root
        .as_deref()
        .map(|path| read_pem(OPENBANKING_ROOT_CERT_FILE, path))
        .transpose()?;

    let mut builder = Client::builder(environment)
        .identity(String::clone(&cert), Secret::from(String::clone(&key)));
    if let Some(root) = &root {
        builder = builder.root_certificate(String::clone(root));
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
