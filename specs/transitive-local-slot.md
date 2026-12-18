# A transitive local package's recorded path must exist after install

The lockfile records a direct package's top-level alias directory, but a
transitive-only package's nominal path is its virtual store slot. In linked
mode a local package uses its source directory as the link target, and the
old implementation never created its slot. The install reported success,
yet `woof check` failed immediately because the locked path was absent.

| Transition           | Implementation                                                                                     |
| -------------------- | -------------------------------------------------------------------------------------------------- |
| Resolve package path | `LockedPackage::effective_package_dir` picks the virtual slot for a transitive-only local source   |
| Copy install         | Pass 1 creates a copied tree in that slot                                                          |
| Linked install       | The corrected materializer links the slot to the original local source after writing virtual trees |
| Check                | Canonicalize the installed directory, then verify its package paths and content hash               |
| Clean                | Detach the link/junction using the existing junction-safe remover; do not traverse it              |

The linked slots are created after tree writes, and an occupied slot is an
error. This prevents any subsequent slot collision from replacing a link or
writing a tree through it into an original source. Nested dependency links
and direct package links still target the original local source as before.

The model checks a single package with intact source, copy or linked
install, verification and cleanup. It does not model collisions, external
mutations or platform-specific filesystem behavior; integration regressions
cover source mutation detection, collision rejection and safe detachment.

```sh
java -jar /path/to/tla2tools.jar -config TransitiveLocalSlot_current.cfg TransitiveLocalSlot.tla
java -jar /path/to/tla2tools.jar -config TransitiveLocalSlot_corrected.cfg TransitiveLocalSlot.tla
```

The current model violates `FreshInstallVerifies`; the corrected model
exhausts 8 distinct states with no violations.
