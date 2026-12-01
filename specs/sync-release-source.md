# Release origin and version alignment

`lint.rs::sync_workspace` implicitly runs a three-stage protocol:

1. **Loaded**: read workspace manifests and normalize each dependency with
   `DependencySpec::source`. The release URL uses the normalized base and
   the repository's `owner/name`.
2. **Planned**: group declarations and pick the highest tag and the matching
   asset and checksum fields in each group. Check-only mode stops here.
3. **Written**: copy those fields into the older entries without changing their
   base URLs (`apply_toml_sync_edits`).

With only `owner/name` as the group key, two distinct release servers can
share a group. The model chooses a higher tag on server B and writes its digest
into a declaration that still fetches from server A. In the corrected
configuration, selection stays within each normalized release base and
repository. The model checks host consistency and that the two declarations on
server A still align. It assumes three valid manifests and does not model
filesystem errors, concurrent writers, or binary content.
