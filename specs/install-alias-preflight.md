# Install alias preflight

`InstallAliasPreflight.tla` follows one install starting from a successfully
installed generation. Dependency resolution and the package path checks pass;
the local alias configuration may or may not be valid.

| State          | Transition                                                         | Implementation                                                              |
| -------------- | ------------------------------------------------------------------ | --------------------------------------------------------------------------- |
| `resolved`     | Finish dependency and package path checks                          | `ops::install`                                                              |
| `prepared`     | Validate and render the alias configuration without writing it     | `emit::prepare_luaurc` (new order only)                                     |
| `materialized` | Replace generated packages, write the lockfile and installed stamp | `link::materialize_project`, `Lockfile::write`, `Lockfile::write_installed` |
| `rejected`     | Reject invalid JSON or an invalid aliases shape                    | Alias preparation                                                           |
| `succeeded`    | Publish aliases and register store references                      | `PreparedLuaurc::write`, `Store::register_project_ref`                      |

With late validation, TLC finds `resolved → materialized → rejected`, at
which point the previous install is already gone. A CLI regression checks
that both lockfiles and the installed dependency survive invalid JSON and a
non-object aliases field, and that an install works after the config is fixed.

The preflight configuration checks six distinct states and preserves the old
install for this deterministic error. It does **not** model write failures,
process crashes, simultaneous commands, or the atomicity of project publication.

From this directory, set `TLC_JAR` to a local `tla2tools.jar` and run:

```sh
java -cp "$TLC_JAR" tlc2.TLC -config InstallAliasPreflight_current.cfg InstallAliasPreflight.tla
java -cp "$TLC_JAR" tlc2.TLC -config InstallAliasPreflight_preflight.cfg InstallAliasPreflight.tla
```

The first command should report `RejectedPreservesExistingInstall` violated;
the second should pass.
