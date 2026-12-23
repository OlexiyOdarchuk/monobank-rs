//! The warning at startup for a key file that group or others can read: it is logged, the
//! app still starts, and it names the variable and the mode, never the file or its path.
//! The certificate and the root certificate are public, so they never warn.
//!
//! Its own test binary: the subscriber is installed for this thread only, and no other
//! test should share the callsite cache with it.

#![cfg(all(
    unix,
    any(feature = "corporate", feature = "openbanking"),
    any(feature = "rustls", feature = "native-tls")
))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

mod support;

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt as _;

use support::{Capture, configure, write};

/// The file at `path` with `mode`.
fn chmod(path: &str, mode: u32) {
    fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
}

/// Boots an app with `variables` and returns the warnings the boot logged.
async fn warnings(variables: impl IntoIterator<Item = (&'static str, String)>) -> Vec<String> {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());
    configure()
        .with_envs(variables)
        .create()
        .boot()
        .await
        .unwrap();
    capture.warnings()
}

#[cfg(feature = "corporate")]
mod corporate {
    use super::*;
    use support::CORPORATE_KEY;

    const VARIABLE: &str = "MONOBANK_CORPORATE_KEY_FILE";

    async fn with_mode(test: &str, mode: u32) -> Vec<String> {
        let path = write(test, "corporate.pem", CORPORATE_KEY);
        chmod(&path, mode);
        warnings([(VARIABLE, path)]).await
    }

    #[laravel::test]
    async fn a_key_readable_by_others_warns_with_its_mode_and_the_app_starts() {
        let capture = Capture::default();
        let _guard = tracing::subscriber::set_default(capture.clone());
        let path = write("perm_corporate_644", "corporate.pem", CORPORATE_KEY);
        chmod(&path, 0o644);

        configure()
            .with_env(VARIABLE, &path)
            .create()
            .boot()
            .await
            .unwrap();

        let warnings = capture.warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        let warning = &warnings[0];
        assert!(warning.contains(VARIABLE), "{warning}");
        assert!(warning.contains("0644"), "{warning}");
        assert!(warning.contains("chmod 600"), "{warning}");
        // Neither the key nor where it is.
        assert!(!warning.contains("MHQCAQEEILRmTjxr"), "{warning}");
        assert!(!warning.contains(&path), "{warning}");
    }

    #[laravel::test]
    async fn readable_by_the_group_or_by_others_each_warns() {
        for (mode, shown) in [(0o640, "0640"), (0o604, "0604"), (0o664, "0664")] {
            let warnings = with_mode(&format!("perm_corporate_{shown}"), mode).await;
            assert_eq!(warnings.len(), 1, "{shown}: {warnings:?}");
            assert!(warnings[0].contains(shown), "{shown}: {warnings:?}");
        }
    }

    #[laravel::test]
    async fn a_key_only_its_owner_can_use_does_not_warn() {
        for (mode, name) in [
            (0o600, "perm_corporate_600"),
            (0o400, "perm_corporate_400"),
            (0o700, "perm_corporate_700"),
        ] {
            let warnings = with_mode(name, mode).await;
            assert!(warnings.is_empty(), "{mode:o}: {warnings:?}");
        }
    }
}

#[cfg(feature = "openbanking")]
mod openbanking {
    use super::*;
    use support::{OPENBANKING_CERT, OPENBANKING_KEY};

    const KEY_VARIABLE: &str = "MONOBANK_OPENBANKING_KEY_FILE";

    /// The boot's warnings with the certificate at `cert_mode` and the key at `key_mode`.
    async fn with_modes(test: &str, cert_mode: u32, key_mode: u32) -> Vec<String> {
        let cert = write(test, "qwac.pem", OPENBANKING_CERT);
        let key = write(test, "qwac.key", OPENBANKING_KEY);
        chmod(&cert, cert_mode);
        chmod(&key, key_mode);
        warnings([
            ("MONOBANK_OPENBANKING_CERT_FILE", cert),
            (KEY_VARIABLE, key),
        ])
        .await
    }

    #[laravel::test]
    async fn a_key_readable_by_others_warns_naming_the_key_variable() {
        let warnings = with_modes("perm_ob_key_644", 0o600, 0o644).await;
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains(KEY_VARIABLE), "{warnings:?}");
        assert!(warnings[0].contains("0644"), "{warnings:?}");
        assert!(
            !warnings[0].contains("8FqRbzrbU+wocQliUfbc"),
            "{warnings:?}"
        );
    }

    /// A certificate is public: any mode is fine.
    #[laravel::test]
    async fn a_certificate_readable_by_others_does_not_warn() {
        let warnings = with_modes("perm_ob_cert_644", 0o644, 0o600).await;
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[laravel::test]
    async fn a_root_certificate_readable_by_others_does_not_warn() {
        let test = "perm_ob_root_644";
        let cert = write(test, "qwac.pem", OPENBANKING_CERT);
        let key = write(test, "qwac.key", OPENBANKING_KEY);
        let root = write(test, "root.pem", OPENBANKING_CERT);
        chmod(&key, 0o600);
        chmod(&root, 0o644);
        let warnings = warnings([
            ("MONOBANK_OPENBANKING_CERT_FILE", cert),
            (KEY_VARIABLE, key),
            ("MONOBANK_OPENBANKING_ROOT_CERT_FILE", root),
        ])
        .await;
        assert!(warnings.is_empty(), "{warnings:?}");
    }
}
