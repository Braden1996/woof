# Release metadata during woof sync

`SyncMetadata.tla` models a single GitHub release dependency that already pins a digest. The newer winning declaration either supplies its own digest or leaves it unset so Woof uses the release's checksums file.

| State     | Transition                                                              | Rust implementation                                  |
| --------- | ----------------------------------------------------------------------- | ---------------------------------------------------- |
| `loaded`  | Group dependencies and pick the winning release                         | `sync_workspace` in `packages/woof-core/src/lint.rs` |
| `planned` | Stop after reporting drift in check-only mode, or apply the edit        | `sync_workspace`                                     |
| `checked` | Return without changing the declaration                                 | `check_only` branch                                  |
| `written` | Write the new tag and replace release metadata, including absent fields | `apply_toml_sync_edits`                              |

**Invariants:** The check path does not edit the manifest; the apply path does not pair a new release with the old release's digest. TLC finds the second violation in `SyncMetadata_current.cfg`. Confirmed with the real CLI on two local manifests: `sync` selected v2's tag and asset but retained v1's digest, and the subsequent `sync --check` reported alignment. No release server was contacted.

**Candidate design:** Replace the digest field as a value including absence, instead of overlaying present values. TLC finds no violation across eight distinct states in `SyncMetadata_replace.cfg`. This model does not check multi-asset transitions, multi-file atomicity, or custom checksum filenames. Woof now applies this replacement in the sync implementation.

Run both configurations from this directory with Java and the official TLC jar:

```sh
for cfg in SyncMetadata_*.cfg; do
  java -XX:+UseParallelGC -cp /path/to/tla2tools.jar tlc2.TLC \
    -workers 1 -noGenerateSpecTE -config "$cfg" SyncMetadata.tla
done
```

The current config should exit non-zero with `MetadataMatchesRelease` violated. The replace config should pass.
