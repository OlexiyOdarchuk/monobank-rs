# Independent review

Use a fresh session and a clean checkout of the pull request head. Start with the
issue, its comments, the project rules and the diff against the target branch.
Read the surrounding callers, the official spec and the pinned Go version where
relevant. Check the head SHA again after review.

- Trace each acceptance criterion to code and evidence. Check the tests against
  independent examples, boundary cases and failure paths. Would a broken
  implementation actually fail them?
- Check wire names, response compatibility, secrets in errors and logs, cancellation,
  duplicate delivery and whether retries could repeat a payment. Look for changes to
  public types, features, dependency versions and the minimum supported Rust version.
- Read the Ukrainian and English instructions together. Verify that examples use the
  API they describe. Check the changelog fragment and any operational steps.
- For automation, review permissions, untrusted input, release gates and failure
  propagation. Check every workflow for the current commit, including skipped jobs.

Report each finding with file and line, triggering conditions, consequence and a way
to verify the fix. Separate open decisions from defects. Report sensitive findings
privately. Skip style covered by linters, repeating a check CI already proves and
reopening settled decisions without new evidence. List what you actually checked
and any gaps. The author handles fixes and a fresh reviewer checks substantial changes.
