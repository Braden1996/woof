# Installed transitive edges

A wrapped archive package stores its hashed source in `pkg/` and adds a
generated `.luaurc` beside it. The alias refers to a generated link or physical
copy under that wrapper's `luau_packages/`. A package can have more than one
materialized copy with independent on-disk contents.

| Transition | Code and observed state                                                                                                                                                                    |
| ---------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Install    | `materialize_project` writes the wrapper, alias and dependency edge. The canonical package payload and receipt match the lock.                                                             |
| Drift      | Removing the nested edge, redirecting the generated alias, or changing a physical nested copy need not change the canonical payload or receipt.                                            |
| Check      | The old check accepted valid canonical payloads even when a generated edge no longer worked. The corrected check verifies the nested alias and target and hashes distinct physical copies. |

TLC finds an acceptance counterexample under the current protocol and checks
all 14 reachable states in the corrected model. The CLI test independently
exercises a nested symlink or junction, then a separate physical copy while
leaving the locked canonical payload untouched.

```sh
cd docs/formal
for config in InstalledEdges-*.cfg; do
    java -cp /path/to/tla2tools.jar tlc2.TLC -config "$config" InstalledEdges.tla
done
```

This checks generated archive-package wrappers. It does not validate root
user-configured aliases, local source packages' own aliases, or races with
external edits during the check.
