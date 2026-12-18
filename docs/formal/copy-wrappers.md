# Physical copy installs: wrapper states

The package graph is resolved and cycle-checked before materialization. This model
starts with a resolved three-package chain and considers only the physical-copy
branch of `packages/woof-core/src/link.rs`.

| Transition              | Code                            | Effect                                                                                                           |
| ----------------------- | ------------------------------- | ---------------------------------------------------------------------------------------------------------------- |
| Prepare raw slots       | Pass 1 in `materialize_project` | Copy the package payload. For a wrapped package the payload goes under `pkg/`. Ignore upstream `luau_packages/`. |
| Wire a wrapper          | Pass 2 in `wire_nested_deps`    | Copy each child's current slot into the parent's generated `luau_packages/` and write the matching `.luaurc`.    |
| Publish the direct copy | Pass 3 in `materialize_project` | Copy the top-level wrapper. The nested alias targets must now all exist.                                         |

The invariant is that a published copy contains the payload reached through each
nested alias in the chain. On the original code, the raw-source filter strips the
generated nested `luau_packages/` directory from the published wrapper. Turning
off that filter for wrapper copies alone leaves a second counterexample: if the
parent was wired first, its child copy remains incomplete after the child slot
is wired. Both fixes are needed: preserve generated directories when copying
prepared slots, and wire wrapped children before copying them.

With the three supplied configurations, TLC found the alias invariant violated
on both the original and filtering-only protocols. The fixed configuration
checked all four reachable states without violations.

```sh
cd docs/formal
for config in CopyWrappers-*.cfg; do
    java -cp /path/to/tla2tools.jar tlc2.TLC -config "$config" CopyWrappers.tla
done
```

This is not a model of filesystem errors, concurrent installs, alias namespace
collisions, local-source dependency layout, or Windows junctions.
