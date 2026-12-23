<p align="center">
  <img src="docs/assets/banner.svg" alt="woof — Package manager for Luau" width="100%">
</p>

<h3 align="center">A standalone package manager for Luau projects.</h3>

<p align="center">
  Pin GitHub release archives, raw <code>.d.luau</code> type definitions, and local workspace packages in <code>woof.toml</code>.<br>
  Verify everything with SHA-256, cache once in a shared store, and link cleanly into <code>luau_packages/</code>.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-2dd4bf" alt="MIT License"></a>
  <a href="docs/ARCHITECTURE.md"><img src="https://img.shields.io/badge/docs-architecture-f59e0b" alt="Architecture"></a>
</p>

```console
$ woof init --name my-addon --kind addon --target wow
Initialized woof.toml

$ woof install
Installed 3 package(s) (3 direct, 1 .d.luau definition(s))
Synced aliases -> .luaurc

$ woof check
OK: verified woof.lock and 3 materialized package tree(s)
```

---

## What is `woof`?

If you write [Luau](https://luau.org/) outside of Roblox Studio—for example [Lune](https://lune-org.github.io/docs/) scripts, standalone Luau libraries, or World of Warcraft addons compiled down to Lua 5.1—dependency management usually ends up as a pile of scripts that download zips into `vendor/`, hand-edited `.luaurc` files, and copy-pasted `.d.luau` type declarations.

`woof` replaces that glue with a single Rust CLI, modeled on the parts of `pnpm`, `uv`, and `cargo` that work well in day-to-day engineering:

- **One manifest, one lockfile.** Declare dependencies in `woof.toml` and commit the deterministic `woof.lock`.
- **Direct GitHub releases and raw files.** Pull pinned `.zip` or `.tar.gz` release assets, or multi-file raw releases (such as a standalone `.d.luau` type file plus JSON metadata) without needing a central package registry.
- **Global cache with hardlinks.** Downloaded archives and extracted trees are verified by SHA-256 and stored once per machine. Projects link files from the cache instead of copying them into every checkout.
- **No postinstall scripts.** Installing dependencies never executes arbitrary shell commands or Lua code from third-party packages.
- **Safe `.luaurc` updates.** `woof` merges its own package aliases into `.luaurc` and leaves your existing settings (`languageMode`, manual aliases like `lune`, lint options) alone.
- **Works with `luau-lsp`, `darklua`, and [Sergeant](https://github.com/Braden1996/sergeant).** Every install stamps `luau_packages/.woof.lock` (a verbatim copy of `woof.lock`), giving editors, bundlers, and build tools one canonical lockfile with exact paths to installed packages, require aliases, and `.d.luau` type files.

---

## Install

Prebuilt binaries are published on [GitHub Releases](https://github.com/Braden1996/woof/releases) for Linux (`x86_64`, `aarch64`), macOS (`arm64`, `x86_64`), and Windows (`x86_64`), each verified by SHA-256.

Linux and macOS:

```sh
curl -fsSL https://github.com/Braden1996/woof/releases/latest/download/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
woof --version
```

Windows (PowerShell):

```powershell
irm https://github.com/Braden1996/woof/releases/latest/download/install.ps1 | iex
$env:Path = "$env:LOCALAPPDATA\woof\bin;$env:Path"
woof --version
```

Pin through [mise](https://mise.jdx.dev/) (`mise.toml`):

```toml
[tools]
"github:Braden1996/woof" = "0.3.6"
```

Or build from source with [Rust](https://rustup.rs) (1.90+):

```sh
git clone https://github.com/Braden1996/woof
cd woof
cargo install --path packages/woof-cli
```

Verify it is on your `PATH`:

```sh
woof --version
```

---

## Quick start

### 1. Create `woof.toml`

Run `woof init` or create `woof.toml` at your repository root:

```toml
[package]
name = "my-app"
version = "0.1.0"
kind = "addon"       # library | binary | types | addon
target = "wow"       # luau | lune | wow | roblox
entry = "src/init.luau"

[luaurc]
sync = true

[dependencies]
# Pinned GitHub release zip with explicit SHA-256; exposes `src/` as `@truemyth`
truemyth = { github = "Braden1996/luau-true-myth", tag = "v0.1.0", asset = "luau-true-myth-0.1.0.zip", sha256 = "65ea1196c1a3019e20403c54355230d08ebde511790e38e1cec149835ad26d68", subpath = "src" }

# Pinned GitHub release where `sha256` is omitted: `woof` reads `SHA256SUMS` from the release and locks it
forevermyth = { github = "Braden1996/wow-forever-myth", tag = "v0.5.0", asset = "wow-forever-myth-0.5.0.zip", subpath = "src", target = "wow" }

# Type-only release with raw files (no zip wrapper) exporting `.d.luau` definitions
wow-types = { github = "Braden1996/wow-forever-luau-types", tag = "v0.6.0", kind = "types", target = "wow", definitions = ["wow-forever.d.luau"], assets = { "wow-forever.d.luau" = "d390010580ea6549b215888859045cc781a9552dd9a86569eed646fddbcaa213", "api-shapes.json" = "e2fa0de9d2d936f5d844cc2a6c01aa77ac5cb8029c1cb9783449ce4d01a0ba24" } }

# Local sibling or workspace package (supports transitive `woof.toml` dependencies)
# shared = { path = "packages/shared", subpath = "src" }
```

Monorepos can also declare `[workspace] members = ["packages/*"]` so member dependencies resolve into a single workspace `woof.lock` and `luau_packages/`.

### 2. Install dependencies

```sh
woof install
```

This creates:

- **`woof.lock`** — Canonical lockfile recording exact URLs, artifact SHA-256 hashes, extracted tree hashes, resolved package/alias paths, `.d.luau` definitions, and transitive edges. Commit this file.
- **`luau_packages/`** — Materialized packages linked from the global cache (with a hidden `luau_packages/.woof.lock` install receipt matching `woof.lock`). Add this directory to `.gitignore`.
- **`.luaurc`** — Updated with `@alias` entries for direct library dependencies (type-only packages stay out of require aliases and go to `definitions` instead).

Use one direct alias per package source across the root manifest and workspace members. The same source can still be referenced under a different name by a transitive dependency. All references to the same source must agree on the alias target subpath; omit it (or use `.`) to select the package root.

### 3. CI and offline installs

In CI, fail the build if `woof.lock` is out of sync with `woof.toml`:

```sh
woof install --frozen
```

If the machine already has a warm global cache (or a restored CI cache directory), you can install with networking disabled:

```sh
woof install --frozen --offline
```

To verify that installed files on disk still match `woof.lock`:

```sh
woof check
```

### 4. Proxies and custom certificates

HTTPS downloads trust the operating system's certificate store (Windows certificate store, macOS Keychain, or the
system bundle on Linux) as well as the bundled Mozilla roots. `SSL_CERT_FILE` and `SSL_CERT_DIR` replace the system
store with a PEM bundle or a directory of certificates, so a TLS-intercepting corporate or sandbox proxy works as long
as its CA is trusted by the system or named in those variables. `HTTPS_PROXY`, `HTTP_PROXY`, and `NO_PROXY` are honoured.

---

## Commands

| Command            | What it does                                                                                                                                                                                                          |
| ------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `woof init`        | Creates a starter `woof.toml` (`--name`, `--kind`, `--target`, `--workspace`, `--force`).                                                                                                                             |
| `woof install`     | Resolves dependencies, verifies SHA-256, populates `luau_packages/`, stamps `luau_packages/.woof.lock`, and updates `.luaurc`. Supports `--frozen`, `--offline`, `--dry-run`, and `--link-mode auto\|hardlink\|copy`. |
| `woof lock`        | Resolves and updates `woof.lock` without changing `luau_packages/`. Supports `--offline`.                                                                                                                             |
| `woof check`       | Verifies `woof.lock` matches `woof.toml`, checks CAS blobs, re-hashes materialized trees, and checks generated package aliases (root aliases only when sync is enabled).                                              |
| `woof lint`        | Audits root and workspace member `woof.toml` files for version drift, alias conflicts, missing entry/definition paths, and unpinned hashes (`--json` supported).                                                      |
| `woof sync`        | Aligns mismatched GitHub release tags across workspace member `woof.toml` files while preserving comments (`--check` for CI).                                                                                         |
| `woof pack`        | Writes a deterministic `<name>-<version>.zip` release archive (`--out-dir`, `--include`, `--extra-artifact`, `--sha256sums`) with normalized `src/` layout and test stripping by default.                             |
| `woof clean`       | Removes `luau_packages/` (safely detaching junctions/symlinks) and removes `woof`-managed aliases from `.luaurc`.                                                                                                     |
| `woof store prune` | Deletes unreferenced blobs and extracted trees from the global cache.                                                                                                                                                 |
| `woof store path`  | Prints the active global cache path.                                                                                                                                                                                  |
| `woof nuke`        | Runs `woof clean`; pass `--store` to also delete the entire global cache.                                                                                                                                             |

Global flags accepted by every subcommand:

- `-C, --manifest-dir <DIR>` — Run against a different project directory.
- `--store-dir <DIR>` (or `WOOF_STORE_DIR`) — Override the global cache directory.

---

## Pack a release

Run `woof pack` to write a reproducible `<name>-<version>.zip` in the current directory. Use `-C <DIR>` to select the manifest, `--out-dir <DIR>` to choose the output directory, or `--out <PATH>` to name the ZIP.

For libraries, addons, and binaries, the entry's nearest `src` directory (or its parent directory when there is no `src`) is packed under `src/`. For an entry at the project root, only Lua and Luau files are collected automatically. Test files ending in `.spec.luau` or `.test.luau` are omitted by default. Pass `--include-tests` to keep them.

Type packages ship their declared definitions at normalized manifest-relative paths. Every archive includes a release manifest with production dependencies and, when present, `LICENSE` and `README.md`. Use repeatable `--include <PATH>` for additional files relative to the manifest directory. Local production dependency paths must point to directories inside the resulting archive. If the required files are not collected automatically at that path, include them explicitly or use a release dependency.

```sh
woof pack --out-dir dist --sha256sums dist/SHA256SUMS --extra-artifact dist/TrueMyth.lua
woof pack --include definitions/api-shapes.json --include definitions/luau-lsp.settings.json
```

`--checksums` is an alias for `--sha256sums`. Repeat `--extra-artifact <PATH>` to add release files to the checksum list. Output and extra artifact paths are relative to the working directory.

---

## How it works

### Global content-addressed cache

`woof` stores verified downloads and extracted package trees under:

- **Windows:** `%LOCALAPPDATA%\woof\store\v1`
- **Linux:** `$XDG_CACHE_HOME/woof/store/v1` (defaults to `~/.cache/woof/store/v1`)
- **macOS:** `~/Library/Caches/woof/store/v1`

Downloads stream directly to a temporary file while computing SHA-256. If the hash does not match `woof.toml`, `woof.lock`, or `SHA256SUMS`, the temporary file is deleted and the command fails. Verified files are renamed atomically into `blobs/sha256/`, extracted into `trees/sha256/`, and keyed by a canonical tree hash.

Commands that use the same store coordinate through a persistent file lock. In particular,
`woof store prune` waits for running installs and lockfile operations to register their
references; `woof nuke --store` removes cached data but leaves the lock file in place for
waiting processes. Start all cooperating commands with the same Woof version. This does not
coordinate manual deletion, a different store root, or older binaries that do not take the lock.

### Project layout and Windows safety

Inside a project, `woof` uses a `pnpm`-style layout:

```text
luau_packages/
├── .woof/pkgs/<alias>@<tree-hash>/   # hardlinked from the global store (falls back to copy across volumes)
├── <alias>/                          # Windows NTFS junction (or Unix symlink) -> .woof/pkgs/...
└── .woof.lock                        # verbatim copy of installed woof.lock for exact drift detection
```

Using NTFS directory junctions on Windows means no Administrator privileges or Developer Mode are needed. When removing `luau_packages/` (`woof clean` or re-installs), `woof` checks reparse-point metadata before recursing so junctions are unlinked without touching local path dependency targets.

### Archive extraction guards

Before writing any file from a `.zip` or `.tar.gz` archive, `woof` rejects:

- Path traversal (`..`), absolute paths, Windows drive prefixes (`C:\`), and NUL bytes
- Windows Alternate Data Streams (`file:stream`), reserved device names (`CON`, `NUL`, `PRN`, `AUX`, `COM1`–`COM9`, `LPT1`–`LPT9`), and trailing dots/spaces
- Symlinks, hardlinks, FIFOs, and device nodes inside archives
- Case-insensitive filename collisions (such as `Init.luau` and `init.luau` in the same archive)
- Decompression bombs via strict per-file (64 MiB), total-archive (256 MiB), and entry-count (20,000) limits

### Using `woof` with Sergeant

[Sergeant](https://github.com/Braden1996/sergeant) provides an optional opt-in `"woof"` plugin (`sgt_woof`) that pairs with `"luau"`:

```jsonc
{
  "plugins": ["luau", "woof"],
}
```

When `"woof"` is enabled in `sergeant.jsonc`:

- `sgt install [--frozen]` delegates to `woof install [--frozen]` when `woof.toml` is present.
- Sergeant excludes `luau_packages/` from source formatting and linting (`stylua`, `selene`).
- `luau-lsp` typechecks and Lua 5.1 builds read `woof.lock` directly to load external `.d.luau` definitions, stage `luau_packages/` into isolated views, and include `woof.toml` / `woof.lock` (plus live local `path` deps) in cache keys.
- `sgt check` and `sgt doctor [--fix]` verify that `luau_packages/.woof.lock` exists and matches `woof.lock` byte-for-byte.

---

## Benchmarks

`woof-core` includes a [Criterion](https://github.com/bheisler/criterion.rs) benchmark suite at [packages/woof-core/benches/core_bench.rs](packages/woof-core/benches/core_bench.rs) covering tree hashing, streaming SHA-256, `SHA256SUMS` parsing, safe zip extraction, hardlink vs. copy materialization, and lockfile round-trips.

Run it locally:

```sh
cargo bench -p woof-core --bench core_bench
```

Criterion medians for woof v0.3.4 (source revision 20e30c2), measured 2026-12-01 on Windows 11 with NTFS and an AMD Ryzen 9 9950X3D. The run used the release profile and 100 samples per benchmark.

| Benchmark                             |    Median | Notes                                                       |
| ------------------------------------- | --------: | ----------------------------------------------------------- |
| `hash_directory_tree/10`              |  357.4 µs | 10 Luau files, canonical tree SHA-256                       |
| `hash_directory_tree/100`             |    2.8 ms | 100 Luau files                                              |
| `hash_directory_tree/300`             |   8.88 ms | 300 Luau files                                              |
| `sha256_file_1mb`                     | 464.82 µs | Streaming 64 KiB buffer (~2.26 GB/s)                        |
| `parse_sha256sums_50`                 |   8.07 µs | 50-line `SHA256SUMS` file                                   |
| `extract_zip_safe_50_files`           |  23.92 ms | Archive validation and bounded extraction                   |
| `materialize_tree_100_files/hardlink` |  49.32 ms | Zero extra disk bytes on NTFS                               |
| `materialize_tree_100_files/copy`     |  73.61 ms | Full physical copy baseline (~1.49 times the hardlink time) |
| `lockfile_serialize_50_pkgs`          | 462.83 µs | Canonical sorted TOML output                                |
| `lockfile_parse_50_pkgs`              |    511 µs | Parse + canonicalize 50 locked packages                     |

---

## Development

This repository uses [Sergeant](https://github.com/Braden1996/sergeant) (`sergeant.jsonc`) alongside standard Cargo commands:

```sh
# Format, lint, typecheck, and boundary checks via Sergeant
sgt check
sgt test

# Or directly with Cargo
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

For design details, module boundaries, and how `woof` compares to `lux`, `pesde`, `wally`, `pnpm`, and `uv`, see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## License

MIT — see [LICENSE](LICENSE).
