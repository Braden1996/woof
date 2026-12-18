# Store prune versus an active producer

The shared content-addressed store has a producer lifecycle and a separate
garbage collector. This model abstracts one artifact:

| State / operation         | Implementation                                                                      |
| ------------------------- | ----------------------------------------------------------------------------------- |
| Staging                   | `Store::create_temp_file` / `create_staging_dir`, followed by writing or extraction |
| Published, not registered | `commit_blob_from_temp` / `commit_tree_from_staging`                                |
| Registered                | `ops::lock` / `ops::install` call `register_project_ref` late in the operation      |
| Mark                      | `Store::prune` reads project reference files and collects live digests              |
| Sweep                     | Prune removes unmarked blobs and trees and iterates the staging directory           |

TLC finds two independent failures of the former uncoordinated order:

- A producer begins staging and prune removes the staging entry.
- A producer commits to the cache, then prune marks and sweeps before the
  project registers the artifact. The producer still needs the cached path.

The corrected model treats in-flight artifacts as protected across materialization,
publication, and reference registration and checks both invariants without a
violation in nine distinct states. Woof now holds a shared store operation lock across these steps.
A lock limited to a single rename would not cover the gap;
coordination needs to span marking/sweeping and the producer's full lifetime or
supply equivalent leases with a fresh liveness check.

The model does not cover garbage-collection progress, crash recovery, separate
store versions, or simultaneous materialization to the same project.

Run from this directory with `TLC_JAR` pointing to a local `tla2tools.jar`:

```sh
for config in StorePruneInterleave_*.cfg; do
  java -cp "$TLC_JAR" tlc2.TLC -config "$config" StorePruneInterleave.tla
done
```

The cached and staging configurations should report the corresponding invariant
violation. The coordinated configuration should complete successfully.
