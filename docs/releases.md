# Preparing and publishing a release

A `vX.Y.Z` tag must match `Cargo.toml`. It starts preparation only. Manual
`workflow_dispatch` defaults to `mode=prepare`, also without publication.
Developer CI is unchanged. The release owner reviews and publishes; the checks
add no approval process and are not a pull request gate.

Preparation keeps the four native builds, Rust tests, build-path/version checks,
notices, archive creation, checksums, formula install checks and compatibility
matrix. Each native runner extracts its actual archive into an empty temporary
home and exports recursive command help and every harness listed by `skill
--help`. No setup, enrollment or organization is used. Only a small explicit
environment is inherited; in particular HARKLIGHT_REMOTE, HARKLIGHT_IDENTITY_DIR
and HARKLIGHT_CA_FILE cannot contaminate help. Package text is discovered from
the archive; binary and third-party notice exclusions have explicit reasons.

Check A resolves customer commands/flags against archive help, skills/roles/rules
against package surfaces, paths against archive files or quoted package-owned
runtime documentation, and public links anonymously. Runtime path resolution is
limited to home-relative paths and profile-relative skill paths; arbitrary
absolute paths do not resolve merely because a paragraph calls them a default.
In frozen release text, candidate release pages resolve to the staged notes and
candidate compare URLs resolve to the exact prepared source commit, allowing
non-tag dry runs before their version tag exists. Customer service addresses,
API routes and reserved examples are identified separately. Internal record IDs
are findings. These checks are mechanical heuristics, not a general prose parser.

`release-files` remains downloadable for the existing manual tap process.
`compatibility` is retained too. After all existing tests succeed, preparation
freezes GitHub-generated release notes plus the compatibility statement, the
formula and compatibility JSON into each native text inventory. Check A also
checks these release surfaces. `prepared-customer-boundary` contains those same
archives, SHA256SUMS, native inventories, reports, generated text and a proof
binding file digests to source commit, tag and prepare run. The prepare job retains the narrowly scoped `contents: write` permission needed
by GitHub's generate-notes endpoint; it creates no release. Publication uses the
frozen notes rather than regenerating customer text after checking.

## Publish the exact prepared bytes

Run publish on the tag ref using the successful prepare run:

```sh
gh workflow run release.yml --ref vX.Y.Z -f mode=publish \
  -f prepare_run_id=PREPARE_RUN_ID
```

The publish dispatch validates tag/version again, requires the successful prepare
run's tag and source SHA to match, and downloads its immutable artifacts. It
compares original checksums, formula and compatibility evidence, checks every
proof digest, and requires a sealed clean Check A report bound to each native
archive, source commit and enriched inventory. Preparation seals the inventories
before Check A and seals its reports afterward. No reader report is supplied.
No build occurs in publish. Tampered or unsealed output blocks publication.
Expired or unavailable artifacts require a new prepare run.

Changes to embedded vendored core text originate in Harklight Server at the
revision recorded by `vendor/harklight/server-ref`; route findings to its owner
rather than editing that copy. Only the owner authorized to accept passages may
add an exact file/quote entry, reason and approver to
`packaging/customer-boundary-allowlist.json` for Check A.

After verification the existing GitHub release is created (prerelease when the
version contains `-`). Stable publication explicitly dispatches fleet delivery
on the default branch. The tap job opens its existing PR if its token is
configured, or leaves the formula for manual handling as before. Publication is
a deployment action. This document does not authorize a release.
