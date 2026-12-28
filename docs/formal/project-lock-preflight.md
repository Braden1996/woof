# Project lockfile preflight

A non-frozen install can bootstrap without `woof.lock`. That permission is
different from treating a directory or a dangling link at `woof.lock` as
absence. An existing regular lockfile can also be read-only: identical canonical
bytes need no write, but changed bytes must be writable before publication.

| Transition                  | Code                                                | Effect                                                                                                                                                                                                                                                                                                  |
| --------------------------- | --------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Inspect/resolve             | `ops::install`, `resolve_project`, `Lockfile::load` | Missing is accepted for a new install; malformed regular files are rejected. The new path inspection also rejects entries that cannot resolve to a regular file, and propagates metadata errors other than an absent entry. A required lock update is opened without truncation before materialization. |
| Replace packages            | `materialize_project`                               | Replace `luau_packages/`, including the previous installed receipt.                                                                                                                                                                                                                                     |
| Publish project lock        | `Lockfile::write`                                   | Serialize the resolved graph to `woof.lock`. The old protocol could first discover that the destination was unusable at this step, after replacing the tree.                                                                                                                                            |
| Publish receipt and aliases | `ops::install`                                      | Stamp the installed receipt and update `.luaurc`.                                                                                                                                                                                                                                                       |

TLC finds two traces for the old protocol: a directory at `woof.lock` causes
failure after the old installation is changed, and a dangling symlink causes a
write to create its target. The path-kind guard alone still permits a changed
read-only lockfile, so
`ProjectLockPreflight-kind-only.cfg` reproduces failure after replacing the
package tree and removing the old receipt. With both preflight guards, TLC
checks both invariants across 28 reachable states with no violations. The CLI
test also covers first install, an unchanged read-only lockfile, and retry
after restoring write access.

```sh
cd docs/formal
for config in ProjectLockPreflight-*.cfg; do
    java -cp /path/to/tla2tools.jar tlc2.TLC -config "$config" ProjectLockPreflight.tla
done
```

This model treats the lock path kind and write access as stable. It does not
prove rollback or atomicity if the path or permissions change after preflight,
the disk fills, or installation is interrupted.
