# Changelog

All notable changes, by release. Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);
versions follow [SemVer](https://semver.org/).

## [Unreleased]

### Changed

- The MCC categories of blocks 7210-7299, 7300-7399, 7500-7599, 7600-7699 and 8100-8199 changed
  in this SDK and the Go SDK together, so relay filters by `categories` match differently.

  In a relay filter, every field combines with AND. A user who wants the old result for some
  codes puts those codes in `mcc` instead of `categories`; for example, the old Hotels were
  `mcc: [[3500, 3999], [7000, 7299]]`, with no `categories`. Mixing `categories: ["Hotels"]` with
  an `mcc` range of codes that left Hotels, such as `[7210, 7299]`, matches nothing.
