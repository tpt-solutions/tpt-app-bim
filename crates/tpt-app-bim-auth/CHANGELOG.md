# Changelog

All notable changes to `tpt-app-bim-auth` are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). The crate is not published
(`publish = false`), so changes are listed under Unreleased until the workspace is versioned.

## [Unreleased]

### Added

- `Validator` for HS256 tokens: shape and size checks, algorithm allow-list, constant-time signature
  check, expiry, required claims, and optional issuer match.
- `Claims` with `sub`, `tenant_id`, `exp` and `iss`.
- `AuthError` describing each rejection reason.
- `sign_hs256` for issuing test and development tokens.
- Base64url encode and decode helpers.
- `MAX_TOKEN_LEN` (8 KiB) as a public limit.
