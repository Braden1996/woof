# Publication of project references

`store prune` can delete a tree or blob without consulting project locks directly.
It computes liveness from the published records in the store's `refs/` directory.

| State                                                                     | Transition                                                     | Implementation                    |
| ------------------------------------------------------------------------- | -------------------------------------------------------------- | --------------------------------- |
| Previous reference valid                                                  | Serialize a replacement without changing the previous record   | `Store::register_project_ref`     |
| New reference staged                                                      | Finish writing and sync a temporary file in the same directory | `NamedTempFile`, `File::sync_all` |
| New reference visible                                                     | Atomically replace the published pathname                      | `NamedTempFile::persist`          |
| Project references read                                                   | Mark all live digests before sweeping                          | `Store::prune`                    |
| Published reference unreadable, invalid, or project metadata inaccessible | Abort before deleting any records or artifacts                 | `Store::prune`                    |

TLC finds the prior failure: an in-place writer truncates the previous reference,
exits before writing valid JSON, and then prune mistakes unknown liveness for
nothing live. The atomic variant keeps the previous reference during staging.
The legacy variant starts with an already-unreadable record and shows that
aborting the sweep retains the live object until the reference is recreated.
The inaccessible project configurations start with a valid reference but a
project root whose metadata cannot be read. Treating that error as missing
reproduces the same deletion; distinguishing it from `NotFound` keeps the
reference and cache intact.
Unpublished temporary files are not project references. They are usually
removed by their owning process; a staging file left by an interrupted process
is not needed for recovery and is not swept as if it were a published record.

This models process interruption with a cooperating writer and collector. It
does not model a power failure, storage bugs, low-level callers bypassing store
coordination, or precise durability of directory metadata after a rename.

Run from this directory with `TLC_JAR` pointing to `tla2tools.jar`:

```sh
for cfg in ProjectRefPublication_*.cfg; do
  java -cp "$TLC_JAR" tlc2.TLC -config "$cfg" ProjectRefPublication.tla
done
```

The in-place configuration should violate `LiveCacheSurvives`; the atomic
and legacy configurations should pass. The inaccessible-ignore configuration
should violate the invariant; inaccessible-error should pass.
