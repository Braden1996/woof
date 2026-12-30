# Pack local dependency closure

`PackDependencyClosure.tla` models the publication guard for a staged ZIP.
The root manifest declares one local production dependency, `parent`, which
declares a local production dependency `child`. Whether each directory is
present in the archive is nondeterministic. A dev-only directory is irrelevant.

| State / transition | Implementation                                                                                      |
| ------------------ | --------------------------------------------------------------------------------------------------- |
| `staged`           | `pack::stage_zip` writes and safely re-extracts the prospective archive                             |
| `Validate`         | `pack::verify_local_dependencies` checks local directories; the corrected version follows manifests |
| `rejected`         | A missing directory stops validation before `pack::pack` persists either output                     |
| `published`        | The guard permits `pack::pack` to proceed to checksum staging and output publication                |

The resolver loads any bundled package manifest and follows its production
edges (`resolve::ResolverContext::resolve_edge`). The current pack verifier
checks only root edges. TLC finds a three-state counterexample: `parent` is
present but `child` is absent; validating `parent` empties the worklist, and
publication is allowed. The corrected configuration follows production edges
of bundled manifests, checking 22 distinct reachable states without violating
`PublishedLocalClosure` or `RejectedPreservesPrevious`.

The CLI regression `pack_requires_transitive_local_production_dependencies_in_the_archive`
checks that existing ZIP and checksum outputs survive the missing-child error.
Including the child then permits an offline `file://` consumer install and
`woof check`, without requiring the bundled parent's dev dependency.

The model uses a fixed tiny graph and abstracts only this local-directory
validation guard, not full resolution, cycles, dependency metadata, IO failures,
concurrent writers, crash consistency, or atomicity of ZIP and checksum publication.

From this directory, set `TLC_JAR` to a local `tla2tools.jar` and run:

```sh
java -cp "$TLC_JAR" tlc2.TLC -config PackDependencyClosure_current.cfg PackDependencyClosure.tla
java -cp "$TLC_JAR" tlc2.TLC -config PackDependencyClosure_corrected.cfg PackDependencyClosure.tla
```

The first command should report an invariant violation; the second should pass.
