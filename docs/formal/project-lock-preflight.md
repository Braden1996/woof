# Project lockfile preflight

A non-frozen install can bootstrap without `woof.lock`. That permission is
different from treating a directory or a dangling link at `woof.lock` as
absence.

| Transition                  | Code                                                | Effect                                                                                                                                                                                                                      |
| --------------------------- | --------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Inspect/resolve             | `ops::install`, `resolve_project`, `Lockfile::load` | Missing is accepted for a new install; malformed regular files are rejected. The new path inspection also rejects entries that cannot resolve to a regular file, and propagates metadata errors other than an absent entry. |
| Replace packages            | `materialize_project`                               | Replace `luau_packages/`, including the previous installed receipt.                                                                                                                                                         |
| Publish project lock        | `Lockfile::write`                                   | Serialize the resolved graph to `woof.lock`. The old protocol could first discover that the destination was unusable at this step, after replacing the tree.                                                                |
| Publish receipt and aliases | `ops::install`                                      | Stamp the installed receipt and update `.luaurc`.                                                                                                                                                                           |

TLC finds two traces for the old protocol: a directory at `woof.lock` causes
failure after the old installation is changed, and a dangling symlink causes a
write to create its target. With the preflight guard, TLC checks both
invariants across 20 reachable states with no violations. The test also covers
first install and retry after restoring the original lock.

```sh
cd docs/formal
for config in ProjectLockPreflight-*.cfg; do
    java -cp /path/to/tla2tools.jar tlc2.TLC -config "$config" ProjectLockPreflight.tla
done
```

This model treats the lock path kind as stable. It does not prove rollback or
atomicity if a path changes after preflight, a regular file cannot actually be
written, the disk fills, or installation is interrupted.
