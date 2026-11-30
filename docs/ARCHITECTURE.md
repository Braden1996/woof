# `woof` Architecture Blueprint

`woof` is a standalone, hyper-fast, deterministic, and secure **Luau package manager** written in Rust (MIT-licensed, `unsafe_code = "forbid"`).

It is purpose-built for modern multi-target Luau projects—especially non-Roblox runtimes such as **Lune**, **World of Warcraft addons** (Luau compiled to Lua 5.1 via `darklua`), standalone **Luau**, and **Roblox**—while integrating cleanly with polyglot build/check orchestrators like [`Braden1996/sergeant`](https://github.com/Braden1996/sergeant).

---

## 1. Motivation & Boundaries

### Why `woof` is Separate from Sergeant

- **Sergeant** owns polyglot task execution, linting, formatting, type-checking, testing, and build orchestration (`stylua`, `selene`, `luau-lsp`, `darklua`, `lune`). It is _not_ a package manager.
- **`woof`** owns dependency resolution, content-addressed caching, cryptographic verification, filesystem materialization into `luau_packages/`, and deterministic metadata emission (`.woof-graph.json` and `.luaurc` aliases).
- Because `woof-core` is an embeddable Rust library and `woof` emits a stable machine-readable graph (`luau_packages/.woof-graph.json`), Sergeant's `luau` and `wow` plugins can consume installed packages and `.d.luau` type definitions without reimplementing resolution or linting inside `luau_packages/`.

### First Real Consumer: `Braden1996/Speedline`

`Speedline` currently vendors external libraries under `packages/` and `vendor/`. With `woof`, it declares external dependencies in `woof.toml`, pins exact cryptographic digests in `woof.lock`, and materializes them cleanly into `luau_packages/`:

1. **`Braden1996/luau-true-myth`** — Pinned GitHub release zip archive (`luau-true-myth-0.1.0.zip` + `SHA256SUMS`), exposing `src/` under `@truemyth`.
2. **`Braden1996/wow-forever-myth`** — Pinned GitHub release zip archive (`wow-forever-myth-0.5.0.zip` + `SHA256SUMS`), which itself depends on `luau-true-myth` and `wow-forever-luau-types` (transitive resolution).
3. **`Braden1996/wow-forever-luau-types`** — **Type-only** multi-file GitHub release (raw assets: `wow-forever.d.luau`, `api-shapes.json`, `luau-lsp.settings.json`, `SHA256SUMS` — no zip wrapper), exporting `definitions = ["wow-forever.d.luau"]` for `luau-lsp` and Sergeant.

---

## 2. Prior-Art Comparison & Licensing Discipline

> **Licensing Notice (Clean-Room Guarantee):**
> `woof` is strictly **MIT-licensed** and written 100% from scratch. Every third-party crate dependency in `Cargo.toml` uses permissive licensing (MIT / Apache-2.0 / ISC / Zlib / Unicode-3.0). **Zero source code is copied from copyleft projects** (notably `lumen-oss/lux` under LGPL-3.0+ and `wally` under MPL-2.0).

| Tool                                                                                        | License                            | What `woof` Adopts (Conceptually)                                                                                                                                                                                                                                                        | What `woof` Intentionally Skips                                                                                                                                                                                                      |
| :------------------------------------------------------------------------------------------ | :--------------------------------- | :--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | :----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **[`lumen-oss/lux`](https://github.com/lumen-oss/lux)**                                     | **LGPL-3.0+** _(no code borrowed)_ | Clean two-layer Rust architecture (`lux-lib` embeddable library + `lux-cli` thin CLI); unified TOML manifest (`lux.toml`); deterministic lockfile with content hashes; async Tokio concurrency; strong workspace lint discipline.                                                        | LuaRocks / `.rockspec` legacy compatibility; C header management and native C rock compilation; `mlua` embedded Lua VM; built-in formatting/linting commands (`lx fmt`/`lx lint` — Sergeant owns orchestration); copyleft licensing. |
| **[`pesde`](https://github.com/pesde-pkg/pesde)**                                           | **MIT**                            | Luau-first multi-target model (`luau`, `lune`, `roblox` — extended by `woof` with `wow`); `.luaurc` alias integration; `luau_packages/` installation directory; global package store; strict clippy lints.                                                                               | Registry-centric workflow that assumes every package lives in a pesde index; pesde-specific script/binary hooks; implicit execution of package scripts.                                                                              |
| **[`wally`](https://github.com/UpliftGames/wally)**                                         | **MPL-2.0** _(no code borrowed)_   | Simplicity of TOML manifest + lockfile; Cargo-style Git registry index model (planned as a pluggable source adapter in Phase 2).                                                                                                                                                         | Roblox-only realm model (`shared`/`server`/`dev`); flat physical copies per project without global CAS deduplication; lack of `.d.luau` definition packages and standalone Luau targets.                                             |
| **[`pnpm`](https://github.com/pnpm/pnpm)**                                                  | **MIT**                            | Global Content-Addressable Store (CAS); virtual package store (`luau_packages/.woof/pkgs/<id>`) populated via hardlinks; top-level alias links via **Windows junctions** / POSIX symlinks; strict isolation (no phantom dependencies); store garbage collection (`store prune`).         | Node.js `node_modules` hoisting heuristics; arbitrary `preinstall`/`postinstall` lifecycle script execution.                                                                                                                         |
| **[`uv`](https://github.com/astral-sh/uv) & [`cargo`](https://github.com/rust-lang/cargo)** | **MIT / Apache-2.0**               | Universal, deterministic, diff-friendly TOML lockfile; strict `--frozen` and `--offline` CI contracts; atomic temp-file + rename commits into global cache; hardlink/reflink-first zero-copy materialization with copy fallback; PubGrub solver path for future semver registry indices. | Language-specific binary wheels / PEP 508 environment markers (`uv`) or compiled artifact target graphs (`cargo`).                                                                                                                   |

---

## 3. Crate & Module Architecture

`woof` uses a lean **two-crate Cargo workspace** (Rust Edition 2024, `resolver = "3"`, `unsafe_code = "forbid"`):

```text
woof/
├── Cargo.toml                  # Workspace manifest, strict clippy & rustc lints
├── docs/ARCHITECTURE.md        # This document
└── packages/
    ├── woof-core/              # Embeddable core library (usable directly by Sergeant)
    │   └── src/
    │       ├── error.rs        # Typed Result/Error hierarchy (thiserror)
    │       ├── manifest.rs     # woof.toml schema, workspace globs, validation
    │       ├── lockfile.rs     # woof.lock deterministic canonical TOML codec
    │       ├── hash.rs         # Streaming SHA-256, canonical tree hash, SHA256SUMS parser
    │       ├── archive.rs      # Safe zip & tar.gz extraction (zip-slip/symlink/bomb guards)
    │       ├── store.rs        # Global CAS store (blobs/ + trees/ + refs/ + prune)
    │       ├── fetch.rs        # Bounded-parallel async HTTP/file fetcher (reqwest + rustls, native + bundled roots)
    │       ├── resolve.rs      # Workspace + transitive dependency graph resolver
    │       ├── link.rs         # CAS -> virtual store hardlinks + Windows junction-safe linker/cleaner
    │       ├── emit.rs         # luau_packages/.woof-graph.json + safe .luaurc alias sync
    │       └── ops.rs          # High-level orchestration (init, lock, install, check, clean, prune, nuke)
    └── woof-cli/               # Thin CLI binary (`woof`) via clap
        └── src/main.rs
```

### Why Two Crates Instead of Six Micro-Crates?

Each subsystem (`manifest`, `lockfile`, `store`, `fetch`, `resolve`, `link`, `emit`) is a self-contained Rust module with explicit data boundaries inside `woof-core`. Keeping them in one library crate avoids premature trait boilerplate, speeds up incremental compilation, and gives downstream Rust consumers (like `sergeant`) a single clean dependency (`woof-core`). If any module ever needs independent versioning (e.g., `woof-manifest`), its module boundary already permits zero-friction extraction.

---

## 4. Manifest (`woof.toml`) & Lockfile (`woof.lock`)

### `woof.toml`

Supports single-package roots and multi-member workspaces:

```toml
[package]
name = "speedline"
version = "0.1.0"
kind = "addon"       # library | binary | types | addon (default: library)
target = "wow"       # luau | lune | wow | roblox (default: luau)
entry = "src/init.luau"
definitions = []     # e.g. ["wow-forever.d.luau"] for type-only packages

[workspace]
members = ["packages/*"]

[luaurc]
sync = true          # Merge managed aliases into .luaurc without clobbering user keys

[dependencies]
# Pinned GitHub release archive (sha256 explicit or auto-resolved from release SHA256SUMS)
truemyth = { github = "Braden1996/luau-true-myth", tag = "v0.1.0", asset = "luau-true-myth-0.1.0.zip", sha256 = "65ea1196c1a3019e20403c54355230d08ebde511790e38e1cec149835ad26d68", subpath = "src" }

# Type-only multi-file GitHub release (raw files, no archive wrapper)
wow-types = { github = "Braden1996/wow-forever-luau-types", tag = "v0.6.0", kind = "types", target = "wow", definitions = ["wow-forever.d.luau"], assets = { "wow-forever.d.luau" = "d390010580ea6549b215888859045cc781a9552dd9a86569eed646fddbcaa213", "api-shapes.json" = "e2fa0de9d2d936f5d844cc2a6c01aa77ac5cb8029c1cb9783449ce4d01a0ba24" } }

# Direct URL archive/file
# helper = { url = "https://example.com/helper-1.0.0.tar.gz", sha256 = "..." }

# Local path dependency (workspace or sibling repo)
# shared = { path = "packages/shared" }

[dev-dependencies]
# Installed alongside dependencies. Packages reachable only via dev dependencies
# are flagged `dev = true` in the graph and lockfile.
```

#### Dependency Source Types

| Source                            | Fields                                                                   | Verification & Resolution                                                                                                                                                                                                                    |
| :-------------------------------- | :----------------------------------------------------------------------- | :------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **GitHub Release Archive**        | `github = "owner/repo"`, `tag`, `asset`, optional `sha256` / `checksums` | Downloads `https://github.com/<repo>/releases/download/<tag>/<asset>` (configurable base URL for mirrors/tests). If `sha256` is omitted during non-frozen `lock`/`install`, fetches `SHA256SUMS` from the same release and locks the digest. |
| **GitHub Release Multi-Asset**    | `github = "owner/repo"`, `tag`, `assets = { "file" = "<sha256 or ''>" }` | Downloads every named asset in parallel, verifies each SHA-256 independently, and commits them as a single immutable CAS tree. Ideal for `.d.luau` + metadata releases like `wow-forever-luau-types`.                                        |
| **Direct URL**                    | `url`, optional `sha256` / `checksums`                                   | Supports `.zip`, `.tar.gz`/`.tgz`, or single raw files (`.luau`, `.d.luau`, `.lua`, `.json`).                                                                                                                                                |
| **Local Path**                    | `path`                                                                   | Resolves relative to the declaring manifest directory; participates in transitive resolution and canonical tree hashing.                                                                                                                     |
| **Pluggable Indices _(Phase 2)_** | `registry`, `wally`, `pesde`, `git` (`rev`)                              | Reserved extension points in `DependencySource` for Git-index registries (Wally/pesde) and pinned Git commits using PubGrub semver resolution.                                                                                               |

### `woof.lock`

Deterministic, canonical TOML (version `1`):

- All packages sorted lexicographically by `(id, alias)` and all maps stored in `BTreeMap`s so lockfiles produce **zero spurious diffs**.
- Records for every resolved package:
  - `id` (stable package identifier, e.g., `github:Braden1996/luau-true-myth@v0.1.0` or `path:packages/shared`)
  - `alias` (logical require alias)
  - `kind` (`library` | `binary` | `types` | `addon`) and `target` (`luau` | `lune` | `wow` | `roblox`)
  - `dev` (`bool`) and `direct` (`bool`)
  - `source` (exact pinned coordinates)
  - `artifacts` (sorted list of `{ filename, url, sha256 }` for every downloaded blob)
  - `tree_sha256` (canonical SHA-256 over the entire extracted directory tree: sorted relative POSIX paths + file lengths + file SHA-256s)
  - `subpath`, `entry`, `definitions`
  - `dependencies` (sorted list of transitive package IDs)

### Frozen & Offline CI Contracts

- **`woof install --frozen`**:
  - Requires `woof.lock` to exist.
  - Verifies that `woof.lock` matches the current `woof.toml` (and workspace members) — fails immediately if manifests drifted or any dependency lacks a locked digest.
  - Never mutates `woof.lock`.
- **`woof install --offline`**:
  - Never opens any network connection.
  - Resolves and materializes purely from the global CAS store (`blobs/` and `trees/`) and local `path` dependencies; fails closed with a clear diagnostic if any required artifact/tree is missing from the local store.
- **`woof install --frozen --offline`**: Ideal air-gapped CI mode.

---

## 5. Content-Addressable Store (CAS) & Materialization

### Global Store Location

Default platform cache directory (overridable via `WOOF_STORE_DIR` or `--store-dir`):

- **Windows:** `%LOCALAPPDATA%\woof\store\v1`
- **Linux:** `$XDG_CACHE_HOME/woof/store/v1` (fallback `~/.cache/woof/store/v1`)
- **macOS:** `~/Library/Caches/woof/store/v1`

### Store Layout (`store/v1/`)

```text
store/v1/
├── blobs/sha256/<2-char-prefix>/<64-hex-sha256>         # Immutable verified raw files/archives
├── trees/sha256/<2-char-prefix>/<64-hex-tree-sha256>/   # Immutable verified extracted package trees
├── refs/<project-path-sha256>.json                      # Active project registrations for GC
└── tmp/                                                 # Staging area for atomic writes & extractions
```

### Atomic Store Commits

1. Downloads stream directly to a unique temp file in `store/v1/tmp/` while updating a streaming `Sha256` hasher.
2. On stream completion, the computed digest is compared against the expected SHA-256 (from `woof.lock`, `woof.toml`, or `SHA256SUMS`). On mismatch, the temp file is deleted immediately and an error is returned (**fail-closed**).
3. Verified blobs are atomically renamed into `blobs/sha256/<ab>/<digest>`.
4. Archives are extracted safely into a staging directory under `store/v1/tmp/`, canonical `tree_sha256` is computed over the extracted files, and the directory is atomically renamed into `trees/sha256/<ab>/<tree_sha256>`.
5. Because every blob and tree is immutable and content-addressed, concurrent `woof` processes never corrupt each other (rename-over-existing / already-exists is a benign race).

### Project Materialization (`luau_packages/`)

Inspired by `pnpm`'s virtual store:

```text
luau_packages/
├── .woof/
│   └── pkgs/
│       └── <sanitized-alias>@<tree-sha256-16>/   # Hardlinked from global CAS tree (copy fallback across volumes)
├── <direct-alias>/                               # Windows Junction (or POSIX symlink) -> .woof/pkgs/...
│                                                 # (For local path deps: junction -> target path, or copy if --link-mode=copy)
└── .woof-graph.json                              # Deterministic metadata graph for Sergeant / luau-lsp / darklua
```

### Windows Junction & Reparse-Point Safety

Windows directory junctions (`IO_REPARSE_TAG_MOUNT_POINT`) are superior to symlinks on Windows because they require **no Administrator privileges or Developer Mode**. However, naive recursive deletion can follow junctions into live source directories (especially dangerous for local `path` dependencies!).

`woof` enforces strict reparse-point safety in `woof-core::link`:

- Every directory traversal uses `symlink_metadata()` (never `metadata()`), and on Windows explicitly inspects `MetadataExt::file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0`.
- `safe_remove_dir_all()` unlinks junctions via `std::fs::remove_dir()` (detaching the reparse point _without_ descending into its target) and removes symlinks via `remove_file()`/`remove_dir()`.
- `woof clean` and `woof install` re-materialization exclusively use `safe_remove_dir_all()`, guaranteeing local path targets and global CAS trees are **never** mutated or deleted.

---

## 6. Security Model

1. **Zero Arbitrary Postinstall Scripts (Hard Default):** `woof` never executes untrusted shell commands, Lua scripts, or build hooks during `install`, `lock`, or `check`.
2. **Cryptographic Fail-Closed Verification:** Every remote archive or raw file asset is verified with streaming SHA-256 before entering the CAS or project workspace. Missing or mismatched hashes abort installation immediately.
3. **Archive Extraction Hardening (`woof-core::archive`):**
   - **Zip-Slip / Path Traversal Defense:** Every archive member path is rejected if it contains `..` components, leading `/` or `\`, Windows drive prefixes (`C:\`), UNC prefixes, or NUL bytes.
   - **Symlink / Hardlink Rejection:** Tar symlinks, hardlinks, device nodes, FIFOs, and zip Unix symlink entries (`S_IFLNK`) are unconditionally rejected so archives cannot plant escaping links.
   - **Resource / Zip-Bomb Limits:** Hard ceilings on uncompressed total bytes (default 256 MiB), per-file bytes (default 64 MiB), and total entry count (default 20,000 files) prevent decompression-bomb DoS.
4. **Canonical Tree Hashing:** Even after extraction, `woof` hashes the entire normalized file tree (`tree_sha256`) and stores it in `woof.lock`, so `woof check` detects any local tampering or drift inside `luau_packages/` or the CAS store.

---

## 7. Luau, `luau-lsp`, `darklua` & Sergeant Interoperability

### 1. Machine-Readable Graph (`luau_packages/.woof-graph.json`)

Written deterministically on every `woof install`:

```json
{
  "schemaVersion": 1,
  "root": {
    "name": "speedline",
    "version": "0.1.0",
    "kind": "addon",
    "target": "wow"
  },
  "packages": [
    {
      "id": "github:Braden1996/luau-true-myth@v0.1.0",
      "alias": "truemyth",
      "kind": "library",
      "target": "luau",
      "direct": true,
      "dev": false,
      "packageDir": "luau_packages/truemyth",
      "aliasTarget": "luau_packages/truemyth/src",
      "entry": "luau_packages/truemyth/src/init.luau",
      "definitions": [],
      "treeSha256": "...",
      "dependencies": []
    },
    {
      "id": "github:Braden1996/wow-forever-luau-types@v0.6.0",
      "alias": "wow-types",
      "kind": "types",
      "target": "wow",
      "direct": true,
      "dev": false,
      "packageDir": "luau_packages/wow-types",
      "aliasTarget": "luau_packages/wow-types",
      "entry": null,
      "definitions": ["luau_packages/wow-types/wow-forever.d.luau"],
      "treeSha256": "...",
      "dependencies": []
    }
  ],
  "aliases": {
    "truemyth": "./luau_packages/truemyth/src"
  },
  "definitions": [
    "luau_packages/wow-types/wow-forever.d.luau"
  ]
}
```

### 2. Non-Destructive `.luaurc` Synchronization

- When `[luaurc] sync = true` (the default), `woof` reads any existing `.luaurc`, preserves all existing top-level keys (`languageMode`, `lint`, `globals`, etc.) and all user-authored aliases (such as `"lune": "~/.lune/.typedefs/0.11.1/"`), updates only `woof`-managed aliases, and removes stale `woof`-managed aliases when a dependency is removed.
- Type-only packages (`kind = "types"`) export their `.d.luau` paths into `definitions` in `.woof-graph.json` without cluttering require aliases unless they also expose a library entry.
- Because all external code lives under `luau_packages/`, Sergeant's `luau` and `wow` plugins simply read `luau_packages/.woof-graph.json` to pass `--definitions=<path>` to `luau-lsp` and configure `darklua` alias bundling while keeping `luau_packages/` completely excluded from `stylua`/`selene`.

---

## 8. CLI Surface & Roadmap

### Phase 1 (Implemented MVP)

- `woof init` — Scaffolds a clean `woof.toml` (with `--name`, `--kind`, `--target`, `--workspace`).
- `woof lock` — Resolves direct, workspace, and transitive dependencies; downloads & verifies SHA-256 (explicit or `SHA256SUMS`); writes canonical `woof.lock` without modifying `luau_packages/`.
- `woof install [--frozen] [--offline] [--dry-run] [--link-mode auto|hardlink|copy]` — Resolves (or verifies locked graph), fetches in parallel into global CAS, materializes `luau_packages/`, emits `.woof-graph.json`, and syncs `.luaurc`.
- `woof check` — Verifies `woof.lock` matches `woof.toml` and cryptographically validates materialized trees in `luau_packages/`.
- `woof clean` — Safely removes `luau_packages/` (junction-safe!) and prunes `woof`-managed `.luaurc` aliases.
- `woof store prune` — Garbage-collects unreferenced blobs and trees from the global CAS store.
- `woof nuke [--store]` — Removes project `luau_packages/` + managed `.luaurc` aliases (and optionally wipes the entire global CAS store).

### Phase 2+ Roadmap

- **Git Tag / Commit Sources:** Shallow clone / archive fetch pinned to exact Git commit SHA.
- **Pluggable Registry & Index Adapters:** Cargo/Wally/pesde Git-index adapters backed by a PubGrub semver solver.
- **Cross-Platform Reflink Fast Path:** Native CoW clones on APFS / Btrfs / XFS / ReFS ahead of hardlinks.
- **Sergeant Native Plugin Hook:** Direct Rust crate integration (`sergeant` -> `woof-core`) to avoid subprocess overhead during `sergeant check`.
