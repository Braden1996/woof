# Root alias when a package is encountered more than once

The resolver's package ID identifies a source independent of edge alias.
A lock package has one alias and one materialized root path. A parent's
`dependency_aliases` map already records nested aliases independently.

| Transition                                      | Implementation                                                              |
| ----------------------------------------------- | --------------------------------------------------------------------------- |
| First edge discovers a package                  | `resolve_edge` inserts one node in `resolved_by_id`                         |
| Nested edge reaches an existing package         | The resolver returns the ID; the parent keeps its own edge alias            |
| First direct edge reaches a nested-only package | The resolver promotes the node, using the direct edge name for the root     |
| Another direct edge uses the same name          | Resolve the same node without adding a duplicate root binding               |
| Another direct edge uses a different name       | Report the conflict, since the current schema has one root binding per node |
| Resolution completes                            | Materialization and the graph use the resolved root alias                   |

Previously, promotion changed the direct flag but left the nested alias in
the node. A successful install would expose the nested name at the root and
omit the requested root alias. With two different direct aliases, only the
first survived even though the install reported success. Both cases are
reproduced without network access in the CLI integration tests.

The model enumerates the visits to one shared node: one nested edge and
either one or two distinct direct aliases. It checks that a successful
single-alias resolution keeps the requested root name and that multiple
distinct root aliases cannot be silently discarded. It does not model
artifact resolution, cycles, edge option overrides, filesystem failures,
or multiple package IDs. Identical direct aliases are not a conflict.

Run from `specs/` with TLC:

```sh
java -jar /path/to/tla2tools.jar -config ResolverRootAlias_current_promotion.cfg ResolverRootAlias.tla
java -jar /path/to/tla2tools.jar -config ResolverRootAlias_current_duplicate.cfg ResolverRootAlias.tla
java -jar /path/to/tla2tools.jar -config ResolverRootAlias_corrected.cfg ResolverRootAlias.tla
```

The current configurations each expose the documented violation. The
corrected configuration exhausts 15 distinct states without a violation.
