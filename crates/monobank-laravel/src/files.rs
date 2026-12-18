//! The clients made from files: the corporate key and the Open Banking certificate.
//!
//! Read when the client is first asked for (the boot asks for each one that is set), so
//! a wrong file stops the app's start. Every error names the variable and the path,
//! which the user typed, and says why; none quotes a byte of the file: the SDK's errors
//! for a key or a certificate never do either.

#[cfg(any(feature = "corporate", feature = "openbanking"))]
use std::io;

/// Reads a file the variable points to, and says which variable and path when it
/// cannot.
#[cfg(feature = "openbanking")]
fn read(variable: &str, path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| unreadable(variable, path, &error))
}

/// Only the kind of error goes into the message (`entity not found`, `permission
/// denied`), never the file's content.
#[cfg(any(feature = "corporate", feature = "openbanking"))]
fn unreadable(variable: &str, path: &str, error: &io::Error) -> String {
    format!(
        "{variable}: cannot read the file `{path}` ({})",
        error.kind()
    )
}

/// The company's key from `path`, and the client that signs with it.
#[cfg(feature = "corporate")]
pub(crate) fn corporate_client(path: &str) -> Result<monobank::corporate::Client, String> {
    use crate::config::CORPORATE_KEY_FILE;
    use monobank::corporate::{Client, CorporateKey, KeyError};

    let key = CorporateKey::from_pem_file(path).map_err(|error| match error {
        KeyError::Io(error) => unreadable(CORPORATE_KEY_FILE, path, &error),
        // `KeyError` never holds key material, so its text is safe to show.
        other => {
            format!("{CORPORATE_KEY_FILE}: the file `{path}` does not hold a usable key: {other}")
        }
    })?;
    Ok(Client::new(key))
}

/// Where the Open Banking client takes its identity from.
#[cfg(feature = "openbanking")]
#[derive(Clone, Debug)]
pub(crate) struct OpenBankingFiles {
    pub(crate) cert: String,
    pub(crate) key: String,
    /// `production` or `stage`; `None` is production. Checked by the config.
    pub(crate) environment: Option<String>,
    pub(crate) root: Option<String>,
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
    let cert = read(OPENBANKING_CERT_FILE, &files.cert)?;
    // Straight into a `Secret`, so the key's text is never held in a plain `String`
    // that something might print.
    let key = Secret::from(read(OPENBANKING_KEY_FILE, &files.key)?);
    let builder = || Client::builder(environment).identity(cert.clone(), key.clone());

    // Built once without the root, so a certificate or key that does not parse is not
    // blamed on the root's variable.
    let client = builder().build().map_err(|error| {
        format!(
            "{OPENBANKING_CERT_FILE} and {OPENBANKING_KEY_FILE}: the files `{}` and `{}` \
             do not hold a usable certificate and key: {error}",
            files.cert, files.key
        )
    })?;
    let Some(root) = files.root.as_deref() else {
        return Ok(client);
    };
    let root_pem = read(OPENBANKING_ROOT_CERT_FILE, root)?;
    builder()
        .root_certificate(root_pem)
        .build()
        .map_err(|error| {
            format!(
                "{OPENBANKING_ROOT_CERT_FILE}: the file `{root}` does not hold a usable \
             certificate: {error}"
            )
        })
}
