# Resolver cache reachability and artifact URLs

A GitHub asset's package ID uses repository, tag and asset names, not the
configured mirror. Retaining the ID and digest when a mirror changes is
useful: the bytes can be reused. But a lockfile also records each artifact
URL, which needs to reflect the manifest independently of cache state.

| Model state or action     | Resolver implementation                                                                                             |
| ------------------------- | ------------------------------------------------------------------------------------------------------------------- |
| Ready with old URL pinned | `resolve_project` loads the existing lock; `resolve_edge` finds the prior entry by package ID                       |
| Select requested mirror   | `resolve_edge` constructs asset URLs from `github_base_url`, and `determine_expected_hash` pins the digest          |
| Tree hit                  | `fetch_and_extract_to_cas` checks matching names, digests and extraction options, then verifies and reuses the tree |
| Blob hit                  | `Fetcher::fetch_blob` reads verified blobs by digest; extraction reconstructs the tree and records each request URL |
| Offline miss              | No verified tree or blob is available to resolve offline                                                            |
| Compare                   | `resolve_project` compares the candidate semantic lockfile with the original in frozen mode                         |
| Accepted                  | The resolver returns the solution; non-frozen install can publish its candidate lockfile                            |

Previously the tree hit returned the entire prior artifact record, not just
the tree and verified digest. TLC shows two counterexamples: a frozen install
accepts the changed mirror on a tree hit, and a non-frozen install accepts a
candidate retaining the old URL. A blob-only store already used the requested
URL. The fix validates frozen URL drift before the cache lookup, and derives
every reused tree's candidate URL from the current requests.

The model covers one already-pinned artifact with fixed filename, digest and
extraction settings; two mirror URLs; and tree, blob-only and empty cache
states. It does not model HTTP, verifier failures, dependency traversal,
concurrency, or installation rollback.

Run from `specs/` with TLC:

```sh
java -jar /path/to/tla2tools.jar -config ResolverArtifactUrl_current.cfg ResolverArtifactUrl.tla
java -jar /path/to/tla2tools.jar -config ResolverArtifactUrl_current_metadata.cfg ResolverArtifactUrl.tla
java -jar /path/to/tla2tools.jar -config ResolverArtifactUrl_corrected.cfg ResolverArtifactUrl.tla
```

Each current configuration violates its invariant. The corrected configuration
exhausts 19 distinct states with no error. The Rust regression is
`github_mirror_drift_is_independent_of_cache_warmth` in
`packages/woof-cli/tests/integration.rs`; it needs no network.
