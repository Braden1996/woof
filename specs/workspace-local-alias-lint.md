# Workspace local alias lint

A direct workspace alias names one resolved package. A relative path's meaning
depends on its declaring manifest directory: two members can both write
`path = "shared"` while referring to different sources, and `shared` and
`../shared` can refer to exactly one source.

| State      | Transition                                                                               | Rust implementation                                   |
| ---------- | ---------------------------------------------------------------------------------------- | ----------------------------------------------------- |
| Loaded     | Read each manifest's dependency declarations                                             | `load_all_manifests`, `lint_single_manifest`          |
| Normalized | Compute the local directory identity                                                     | `lint_single_manifest`                                |
| Linted     | Group the same alias by its source key and report conflicts                              | `lint_cross_manifest_drift`                           |
| Resolved   | Resolve the actual dependency and reject if its alias already denotes another package ID | `compute_package_id`, `ResolverContext::resolve_edge` |

The model fixes the alias and chooses two valid declarations, each with a raw
spelling and a canonical target. The original model compares spelling; the
corrected model compares target identity. The invariant is agreement between
lint and resolution on whether the alias has conflicting sources. Real CLI
integration tests exercise both false acceptance and false rejection. TLC 1.8.0
finds a four-state counterexample with the original model (exit 12); the
corrected model checks all 64 reachable states (exit 0).

```sh
cd specs
for config in WorkspaceLocalAliasLint_*.cfg; do
  java -cp /path/to/tla2tools.jar tlc2.TLC -workers 1 -config "$config" WorkspaceLocalAliasLint.tla
done
```

The model abstracts filesystem path resolution and only models the direct-alias
source conflict, not missing paths, other lint checks, filesystem mutation,
transitive resolution, or installation publication.
