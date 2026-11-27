# woof

A standalone, hyper-fast, reliable, and secure **Luau package manager** written in Rust.

`woof` is designed for multi-target Luau projects (`luau`, `lune`, `wow`, `roblox`), featuring:

- **Pinned GitHub release archives & multi-file assets** (`.zip`, `.tar.gz`, raw `.d.luau` / `.json` assets) with explicit SHA-256 or automatic `SHA256SUMS` verification
- **Local path & workspace member dependencies** with transitive resolution and cycle detection
- **Global Content-Addressable Store (CAS)** (`%LOCALAPPDATA%\woof\store\v1` on Windows, `$XDG_CACHE_HOME/woof/store/v1` on Linux, `~/Library/Caches/woof/store/v1` on macOS)
- **Zero-copy hardlink + Windows junction materialization** (`luau_packages/.woof/pkgs/` + `luau_packages/<alias>`), with strict Windows junction/reparse-point-safe cleanup
- **Security by default**: zero arbitrary postinstall scripts, streaming SHA-256 verification (fail-closed), zip-slip / path-traversal / symlink / zip-bomb extraction guards, and `unsafe_code = "forbid"`
- **First-class Luau & Sergeant interoperability**: deterministic `luau_packages/.woof-graph.json`, non-destructive `.luaurc` alias synchronization, and first-class `.d.luau` type-definition packages
- **Deterministic CI workflows**: `woof install --frozen --offline` and `woof check`

## Quick Start

```sh
# Initialize a new woof.toml
woof init --name my-addon --kind addon --target wow

# Resolve & lock dependencies
woof lock

# Install dependencies into luau_packages/ and sync .luaurc
woof install

# Air-gapped CI install from warm cache
woof install --frozen --offline

# Verify lockfile and materialized tree integrity
woof check

# Junction-safe project cleanup & CAS garbage collection
woof clean
woof store prune
```

## Example `woof.toml`

```toml
[package]
name = "speedline"
version = "0.1.0"
kind = "addon"
target = "wow"
entry = "src/init.luau"

[dependencies]
truemyth = { github = "Braden1996/luau-true-myth", tag = "v0.1.0", asset = "luau-true-myth-0.1.0.zip", sha256 = "65ea1196c1a3019e20403c54355230d08ebde511790e38e1cec149835ad26d68", subpath = "src" }
wow-types = { github = "Braden1996/wow-forever-luau-types", tag = "v0.6.0", kind = "types", target = "wow", definitions = ["wow-forever.d.luau"], assets = { "wow-forever.d.luau" = "d390010580ea6549b215888859045cc781a9552dd9a86569eed646fddbcaa213" } }
```

## Architecture

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the complete architecture blueprint, CAS store layout, security model, and comparison with `lux`, `pesde`, `wally`, `pnpm`, `uv`, and `cargo`.

## License

MIT — see [LICENSE](LICENSE).
