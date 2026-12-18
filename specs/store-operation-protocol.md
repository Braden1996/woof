# Store operation rendezvous

All coordinating clients of one store open the same lock file, then
acquire it before starting the operation. The lock lasts through reference
registration (or the end of maintenance), not just through CAS rename.

| Operation      | State sequence under the lease                                               |
| -------------- | ---------------------------------------------------------------------------- |
| Install / lock | Resolve → stage/fetch → verify/commit → materialize or write lock → register |
| Check          | Read lock → resolve offline → verify receipt/materialized packages           |
| Prune          | Read references → mark live digests → sweep cached artifacts and staging     |
| Clean          | Remove installed state and aliases → unregister                              |
| Nuke           | Clean → remove store contents except the lock rendezvous                     |

A path is not a lock identity. In the unlinked model, `nuke` can remove the
lock while its own descriptor is open. A contender can then open a
replacement file, acquire its lock, and enter before `nuke` has left. A
waiting descriptor that had opened the previous file can also survive the
deletion on Unix. The model's invariant is that at most one actor can run
at once. Retaining the original file keeps all open handles in the same
lock domain.

Run both configs with `TLC_JAR` pointing to `tla2tools.jar`:

```sh
for cfg in StoreOperationProtocol_*.cfg; do
  java -cp "$TLC_JAR" tlc2.TLC -config "$cfg" StoreOperationProtocol.tla
done
```

The retained config should hold; the unlinked config should violate
`SingleActiveOperation`. See also the cache liveness model in [PR #5](https://github.com/Braden1996/woof/pull/5) for the
unsafe staging and commit-to-registration interleavings without coordination.
This model abstracts the lock implementation and assumes cooperating clients.
It does not cover fairness, crash durability, an external deletion of the
store directory, or a legacy binary that does not use the lock.
