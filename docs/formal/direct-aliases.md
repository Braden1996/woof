# Direct alias resolution

Luau resolves require aliases case-insensitively. A direct workspace binding
therefore cannot distinguish `Lib` from `lib`, even on a case-sensitive filesystem.
See [Luau's alias semantics](https://rfcs.luau.org/require-by-string-aliases.html).

`Manifest::validate` rejects case-distinct aliases in one dependency namespace.
`ResolverContext::resolve_edge` resolves a direct edge into the shared root
namespace, now keyed by ASCII lowercase while retaining its declared spelling
and package ID. An identical spelling and source may be shared; another binding
to the same key is rejected. The existing different-alias/same-source guard
continues to apply. Only after all direct edges resolve does `ops::install`
materialize and publish the installation. A collision leaves the old install
and its metadata intact.

TLC explores two direct edges in either order, with three spellings and two
sources. With the original case-sensitive key, the four-state counterexample
publishes `Lib` and `lib` for different sources. With the corrected key, all
114 reachable states satisfy both invariants: published aliases have unique
Luau keys and a rejected resolution preserves the old installation.

```sh
cd docs/formal
for config in DirectAliases-*.cfg; do
    java -cp /path/to/tla2tools.jar tlc2.TLC -config "$config" DirectAliases.tla
done
```

The model covers direct resolver conflicts, not manually configured aliases,
transitive materialization or filesystem failures during publication.
