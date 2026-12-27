# Publishing the SDK

Only the maintainer publishes. Opening or merging a pull request runs a dry run.
Neither event publishes a crate. The first release still needs the decisions in
[#16](https://github.com/OlexiyOdarchuk/monobank-rs/issues/16).

## Prepare a release pull request

1. Set the workspace version and every exact internal requirement in the root
   `Cargo.toml` together. The first SDK version is `1.0.0`. The requirement on the
   facade `monobank` (for `monobank-laravel`) is not exact: it names the release
   line, `version = "1.0"` for `1.0.0`. Later `1.x` releases satisfy it; raise it
   when Laravel needs something newer or the major changes. Keep the separate
   `monobank-laravel` version on the minor of `laravel-rust` it supports. Give it a
   new version too when its dependency on the facade changes. Refresh and review
   `Cargo.lock` with `cargo check --workspace --all-features`.
2. Review the fragments, including changes from before fragments were introduced.
   Run `python3 scripts/changelog.py 1.0.0` with the actual SDK version. It inserts
   the sorted fragments below the Unreleased heading. Check the text, include
   the Laravel version and remove the merged fragments with `git rm .changelog/*.md`.
   Commit both changes together.
3. Check package metadata, licences and contents with `cargo package --workspace --list`.
   From a clean commit run `cargo publish --workspace --dry-run --locked` on stable
   Cargo with workspace publishing support. It packages and verifies the crates in
   dependency order without uploading. Resolve errors before tagging.
4. Require the `required` job from CI in branch protection. It aggregates the jobs
   in `ci.yml`. Review other workflows too, including dependency and site checks.
   After review, merge and check the exact main commit. Tag it `v1.0.0` (substitute
   the prepared version) and push that tag only when ready to publish.

## First publication of each crate

Review availability of every name and verify the publishing account's email on
crates.io. Use a temporary local credential with permission to create the crates.
Use `cargo login` interactively on a trusted workstation. Keep the credential out
of GitHub, shell history and logs. Check out the reviewed tag and run
`cargo publish --locked -p NAME` once per new crate in this order, waiting for
each version to appear in the registry before its dependents.

1. `monobank-types`, `monobank-core`
2. `monobank-personal`, `monobank-corporate`
3. `monobank-business`, `monobank-acquiring`, `monobank-installment`, `monobank-openbanking`
4. `monobank-testkit`, `monobank`, `monobank-laravel`

Log out with `cargo logout` and revoke the temporary token on crates.io even if a
step failed. Published versions are immutable. After a partial failure, check the
registry and resume with the missing crates only.

## Later releases with trusted publishing

Before enabling the workflow, create the GitHub environment `release`. Require
manual review, restrict deployments to protected release tags matching `v*` and
`monobank-laravel-v*`, and
restrict who can create or change those tags. In each crate's settings on
crates.io configure a [trusted publisher](https://crates.io/docs/trusted-publishing)
for GitHub repository `OlexiyOdarchuk/monobank-rs`, workflow filename
`release.yml` and environment `release`. Check all three values for every crate.

Dispatch **Publish to crates.io** on the reviewed tag, for example
`gh workflow run release.yml --ref v1.0.1`. Check the commit and version before
approving the deployment. The workflow checks the tag, repeats the dry run and
uses [GitHub OIDC](https://github.com/rust-lang/crates-io-auth-action) to get a
temporary crates.io token for the publish step. No stored registry secret is needed.

An SDK tag such as `v1.0.1` must match the workspace version and publishes all
SDK crates except `monobank-laravel`. After a partial failure check the registry
and resume with the missing SDK crates only, for example
`gh workflow run release.yml --ref v1.0.1 -f packages="monobank-testkit monobank"`.
Cargo puts the named crates in dependency order.

For a Laravel release, update the version in `crates/monobank-laravel/Cargo.toml`
and refresh the lock file. Tag the reviewed commit with that exact version, for
example `monobank-laravel-v0.5.1`, and run
`gh workflow run release.yml --ref monobank-laravel-v0.5.1`. Only
`monobank-laravel` can be published from this tag. When releasing both, push
both tags and finish the SDK release first so the required facade is available.

After each release check crates.io and docs.rs for every crate, install the facade
in a fresh project with `cargo add monobank` and run the README example. Check
the Laravel package separately. Publish the release notes from `CHANGELOG.md`.
