---
name: release
description: Cut and publish a new Woof release end-to-end: clean up obsolete code/docs, run Sergeant and Cargo gates, refresh README and any benchmarks, build and publish Linux/macOS/Windows release archives locally, publish crates.io packages, sync sergeant-releases defaults, and cascade upgrades across all Braden1996 repositories.
---

# Woof Release Skill

Follow these steps in order when cutting a new `vX.Y.Z` release of `woof`.

## 1. Pre-Release Cleanup & Verification

1. **Delete dead weight.** Remove obsolete code, stale docs, unused fixtures, and scratch files. Keep one concise top-level `README.md`; avoid deep nested documentation trees.
   - Run all quality gates (Sergeant builds and checks `woof`):
     ```sh
     sgt fix
     sgt doctor
     sgt check
     sgt test
     cargo clippy --workspace --all-targets --locked -- -D warnings
     RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
     cargo test --workspace --locked
     ```
2. **Commit cleanup** cleanly before bumping the version.

## 2. Version Bump

1. Update `[workspace.package].version` in `Cargo.toml` to `X.Y.Z`.
2. Update `Cargo.lock` (`cargo check --workspace` or `cargo update --workspace`).
3. Commit: `release: cut vX.Y.Z`.

## 3. Benchmarks & README Audit

1. **Benchmarks (when performance changed):** Run any cross-platform install/resolve benchmarks on Windows, macOS, and Linux, regenerate any chart images, and place detailed benchmark tables inside collapsed `<details><summary>...</summary> ... </details>` blocks in `README.md`.
2. **Update `README.md`** using these rules:
   - **Single README:** Keep user-facing documentation in one top-level `README.md` (no deep nested doc sprawl).
   - **Writing style:** ~80% toward ASD Simplified Technical English — short sentences, active voice, concrete terms, no hype. A midweight product engineer with no Luau or `woof` background must understand it immediately.
   - **Top summary:** Open with a short summary of what `woof` is and how it differs from ad-hoc vendor scripts or Roblox-only tools (one `woof.toml` + `woof.lock`, SHA-256 verified GitHub releases & `.d.luau` types, shared hardlink cache, zero postinstall scripts, safe `.luaurc` merging).
   - **Accuracy:** Ensure every version pin matches `Cargo.toml` (`mise.toml` snippet, `rust-version`, install commands, and CLI output examples).
3. Commit README and benchmark updates.

## 4. Build Release Archives Locally (All Platforms)

> **Note:** Build locally while GitHub Actions credits are exhausted. Use `.github/scripts/release.sh` so archive layout, checksums, and smoke tests match CI.

Build all 5 targets against tag `vX.Y.Z`:

| Target                       | Where to build                                               | Command                                                        |
| ---------------------------- | ------------------------------------------------------------ | -------------------------------------------------------------- |
| `x86_64-pc-windows-msvc`     | Local Windows (Git Bash)                                     | `.github/scripts/release.sh x86_64-pc-windows-msvc vX.Y.Z`     |
| `aarch64-apple-darwin`       | Linked MacBook Pro                                           | `.github/scripts/release.sh aarch64-apple-darwin vX.Y.Z`       |
| `x86_64-apple-darwin`        | Linked MacBook Pro (`rustup target add x86_64-apple-darwin`) | `.github/scripts/release.sh x86_64-apple-darwin vX.Y.Z`        |
| `x86_64-unknown-linux-musl`  | Linux host / OrbStack / Docker (`musl-tools`)                | `.github/scripts/release.sh x86_64-unknown-linux-musl vX.Y.Z`  |
| `aarch64-unknown-linux-musl` | ARM64 Linux / OrbStack / Docker (`musl-tools`)               | `.github/scripts/release.sh aarch64-unknown-linux-musl vX.Y.Z` |

Then assemble and verify:

1. Collect all 5 `woof-<target>.tar.gz`, 5 `.sha256` files, `install.sh`, and `install.ps1` into one staging directory `dist/`.
2. Build the combined checksum file:
   ```sh
   cat dist/woof-*.sha256 | sort -k2 > dist/SHA256SUMS
   ```
3. Verify every Unix tarball extracts an executable (`0755`) `woof` binary and every native binary prints `woof X.Y.Z`.

## 5. Publish GitHub Release & crates.io

1. **Tag & publish on GitHub:**
   ```sh
   git tag vX.Y.Z
   git push origin main vX.Y.Z
   gh release create vX.Y.Z --title vX.Y.Z --generate-notes --target "$(git rev-parse HEAD)" dist/*
   ```
2. **Publish crates in dependency order** (if `CARGO_REGISTRY_TOKEN` / `cargo login` is configured):
   ```sh
   cargo publish -p woof-core --locked
   sleep 20
   cargo publish -p woof-cli --locked
   ```
3. **Smoke-test the published release:** Download via `install.ps1` (Windows) and `install.sh` (macOS/Linux) into a temp dir and confirm `woof --version` prints `woof X.Y.Z`.

## 6. Sync `sergeant-releases` & Cascade Upgrades Across `Braden1996` Repos

Upgrade in bottom-up dependency order so every downstream repository validates against the new `woof`:

1. **Tooling & actions:**
   - Update default `woof` version in `Braden1996/sergeant` (if pinned in `woof` plugin/docs) and `Braden1996/sergeant-releases` (`actions/setup-luau`, README).
2. **Base Luau packages:**
   - `Braden1996/luau-true-myth`
   - `Braden1996/wow-forever-luau-types`
3. **Mid-tier Luau packages:**
   - `Braden1996/wow-forever-myth`
4. **Top-level applications:**
   - `Braden1996/wow-elevenreader`
   - `Braden1996/Speedline`

For each repository:

- Update `mise.toml` (`[tools."http:woof"].version = "X.Y.Z"` or `"github:Braden1996/woof"`) and refresh `mise.lock` (`mise lock`) if present.
- Update any `.github/workflows/*.yml` `woof` version pins.
- Run `mise install`, `woof install --frozen`, `woof check`, and `sgt check && sgt test`.
- Commit (`chore: bump woof to vX.Y.Z`) and push.
