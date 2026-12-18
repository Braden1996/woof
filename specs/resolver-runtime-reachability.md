# Runtime reachability after a shared package is discovered through a dev edge

The resolver installs runtime and development dependencies together. A
package is development-only exactly when it is not reachable from any
runtime dependency of the root manifest or a workspace member. Labeling a
node from its first path through the graph is not sufficient.

| Transition                            | Resolver implementation                                                                               |
| ------------------------------------- | ----------------------------------------------------------------------------------------------------- |
| Collect root and workspace edges      | `resolve_project` collects normal and dev edges, with the root's dev edges ahead of workspace members |
| Visit unseen edge                     | `resolve_edge` applies the incoming dev flag while recursively visiting regular child dependencies    |
| Revisit an existing node from runtime | `resolve_edge` promotes that node but returns early, leaving previously visited descendants unchanged |
| Complete classification               | The corrected implementation walks dependency IDs to a fixed point starting at direct runtime nodes   |
| Publish                               | The lockfile and installed graph carry consistent `dev` flags                                         |

In the current model, visiting a root dev edge first discovers `shared →
middle → leaf` as dev-only. A member's runtime edge promotes `shared`
without revisiting the rest of the chain. TLC finds the incorrect published
classification. The corrected model checks the closure and preserves an
unrelated dev-only package. It exhausts 9 distinct states.

The bounded model checks both visit orders for one shared chain and one
isolated dev tool, plus the dev-only case. It does not model source
fetching, cycles, alias policies, or materialization. The Rust integration
regression exercises the workspace member's transition from no runtime
dependency to a shared runtime dependency, checking both lock and graph.

```sh
java -jar /path/to/tla2tools.jar -config ResolverRuntimeReachability_current.cfg ResolverRuntimeReachability.tla
java -jar /path/to/tla2tools.jar -config ResolverRuntimeReachability_corrected.cfg ResolverRuntimeReachability.tla
```
