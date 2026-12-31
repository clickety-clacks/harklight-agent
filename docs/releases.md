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
are findings. These checks are mechanical heuristics, not a general prose parser;
Check B reads every exported text surface, including passages without references.

`release-files` remains downloadable for the existing manual tap process.
`compatibility` is retained too. After all existing tests succeed, preparation
freezes GitHub-generated release notes plus the compatibility statement, the
formula and compatibility JSON into each native text inventory. Check A also
checks these release surfaces. `prepared-customer-boundary` contains those same
archives, SHA256SUMS, native inventories, reports, generated text and a proof
binding file digests to source commit, tag and prepare run. The prepare job retains the narrowly scoped `contents: write` permission needed
by GitHub's generate-notes endpoint; it creates no release. Publication uses the
frozen notes rather than regenerating customer text after reading.

## Read the prepared customer text outside CI

Download `prepared-customer-boundary` from the successful tagged preparation:

```sh
gh run download PREPARE_RUN_ID --name prepared-customer-boundary --dir prepared
```

Check B runs on these inventories, so a release owner can read every native
archive without executing foreign binaries. The inventories bind their exports
to each archive SHA-256; the prepare job produced them on native runners. Use the
scripts from the prepared tag. For the default reader, provide provider
authentication in the environment outside CI (for example, `ANTHROPIC_API_KEY`).
Bare mode does not load OAuth or keychain credentials from an existing CLI
profile; no credential files are read or copied into the reader room.
Set `CUSTOMER_READER_BLANK_TERMS` privately to a JSON array of organization terms
the reader must not know. Never commit those terms or model credentials. Then:

```sh
mkdir -p reader-reports
for inventory in prepared/*.inventory.json; do
  python3 scripts/check_customer_reader.py "$inventory" \
    --output "reader-reports/$(basename "$inventory").report.json"
done
python3 scripts/verify_customer_reader_report.py combine --tag vX.Y.Z \
  --output reader-report.json reader-reports/*.report.json
```

The default reader starts each call in a new temporary directory with HOME and
XDG directories set to that empty room. It uses Claude's `--bare` mode to disable
CLAUDE.md discovery and automatic memory, plus an explicit system prompt, empty
setting sources, empty MCP configuration, no tools or slash commands, and no session persistence. It first probes for private knowledge and
available tools; a failed or nonblank probe blocks reading. Each subsequent call
receives only the public README, package inventory, fixed measured question and
one shipped text surface. Provider failures and malformed answers block; one
retry cannot erase a finding. The reader stores exact file/quote findings.
`--model` selects a model; `--reader-command` supports an equivalent isolated
stdin/JSON reader, and is also useful for synthetic protocol checks. Its operator
is responsible for preserving the same isolation contract. CI has no reader or
model credential.

Rewrite findings before cutting a fresh candidate. Changes to embedded vendored
core text originate in Harklight Server at the revision recorded by
`vendor/harklight/server-ref`; route findings to its owner rather than editing
that copy. Only the owner authorized to accept passages may add an exact
file/quote entry, reason and approver to
`packaging/customer-boundary-allowlist.json`. It starts empty. Reports cannot
approve their own findings: publication checks them against the tag's allowlist.

## Publish the exact prepared bytes

Run publish on the tag ref, with either combined report JSON or a report URL and
its SHA-256:

```sh
gh workflow run release.yml --ref vX.Y.Z -f mode=publish \
  -f prepare_run_id=PREPARE_RUN_ID \
  -f reader_report_json="$(cat reader-report.json)"
# Or use -f reader_report_url=PUBLIC_REPORT_URL -f reader_report_sha256=SHA256
```

GitHub limits the combined workflow dispatch input payload to 65,535 characters
([workflow syntax](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#onworkflow_dispatchinputs)).
A four-archive reader report can exceed that limit. For large reports, host the
unchanged report JSON at a URL reachable by the publish runner, calculate its
SHA-256 locally, and use `reader_report_url` plus `reader_report_sha256` instead
of `reader_report_json`. The publisher verifies the downloaded report's digest
before checking its contents.

The publish dispatch validates tag/version again, requires the successful prepare
run's tag and source SHA to match, and downloads its immutable artifacts. It
compares original checksums, formula and compatibility evidence, checks every
proof digest, and requires a clean, blank reader report covering each of the four
archives and every sealed text surface. No build occurs in publish. A missing,
stale, partial or failed report blocks publication. Expired or unavailable
artifacts require a new prepare and reader run; do not rebuild after reading.

After verification the existing GitHub release is created (prerelease when the
version contains `-`). Stable publication explicitly dispatches fleet delivery
on the default branch. The tap job opens its existing PR if its token is
configured, or leaves the formula for manual handling as before. Publication is
a deployment action. This document does not authorize a release.
