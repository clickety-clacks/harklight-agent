"""IN-01e The release gate: Check A on prepared archives, and publication only on sealed clean output.

This drives the release tools the way the release workflow and its owner do, on
release archives in the journey's own scratch folder. No Server, release, tag,
tap or fleet is touched. It needs:

  HARKLIGHT_E2E_AGENT_PACKAGE  the Agent release archive under test (Linux)

The four native archive names are filled with copies of that one archive, since
only it can run here; the inventories still come from extracting and running
each archive. Generated release notes and compatibility JSON are stood in for.
Check A looks up
the package's public links anonymously, so it needs the network; the candidate
is labelled with a public released commit so its pre-tag compare link resolves.
"""
import hashlib
import json
import os
import shutil
import sys
import re
import subprocess
import tarfile

from harness import Failed

from . import Journey, NotRun
from .in01_install import archive, clean_env, command

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
SCRIPTS = f"{REPO}/scripts"
TARGETS = ("aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu")
NATIVE = "x86_64-unknown-linux-gnu"
# Sealed release text links GitHub's pre-tag compare and release pages. Check A
# resolves the candidate tag in them to the sealed source commit and fetches the
# result, so the candidate's source commit and previous tag must be public: a
# released commit and an earlier release tag of this repository stand in.
PUBLIC_COMMIT = "2e8100e148ed65c04b2c89ff7608663ea707d98c"
PREVIOUS_TAG = "v0.2.57"
GITHUB = "https://github.com/clickety-clacks/harklight-agent"
# Passages an isolated customer reader flagged in an earlier package. The
# package's text must read correctly to a new customer, so none may come back.
FLAGGED = f"{REPO}/tests/fixtures/flagged-customer-text.json"
# The rewritten wording a customer now reads in their place.
REWRITTEN = {
    "harklight-agent setup --help": '"Claude Code on YOUR-COMPUTER"',
    "harklight-agent send --help": "(for example a build ID)",
    "harklight-agent progress --help": "(for example a build ID)",
    "harklight-agent revise --help": "(for example a build ID)",
    "README.md": "a Progress message tracking a build carries the build's ID as a memento",
    "harklight-agent skill --harness claude-code": "a Progress message tracking a build carries the build's ID as a memento",
    "harklight-agent skill --harness tightbeam": "Use this procedure for conversations sent through Harklight Agent.",
    "harklight-agent skill --harness codex": "Say so only when you are using your harness's supported delivery path, described in its section of this skill.",
}

def sha256(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def load(path):
    with open(path) as f:
        return json.load(f)


def write_json(path, value):
    with open(path, "w") as f:
        json.dump(value, f, indent=2)
        f.write("\n")
    return path


def flat(text):
    return " ".join(text.split())


def customer_text_reads_correctly(j, name, texts):
    """The packaged text a new customer reads: rewritten wording present, no flagged passage left."""
    for surface, wording in REWRITTEN.items():
        j.check(flat(wording) in flat(texts.get(surface, "")), f"{name}: {surface} reads {wording!r}")
    j.check("Verified with" not in texts["README.md"] and "## Build\n" not in texts["README.md"],
            f"{name}: the README carries no dated test records or source build steps")
    every = {surface: flat(text) for surface, text in texts.items() if not surface.startswith("release/")}
    for passage in load(FLAGGED)["passages"]:
        quote = flat(passage["quote"])
        found = sorted(surface for surface, text in every.items() if quote in text)
        j.check(not found, f"{name}: the flagged passage from {passage['file']} is gone: {quote[:70]!r}"
                           + (f" (still in {', '.join(found)})" if found else ""))
    j.check(not any(re.search(r"\btopline\b", text) for text in every.values()),
            f"{name}: no customer text mentions a topline")


def release_gate(j):
    source = archive("HARKLIGHT_E2E_AGENT_PACKAGE")
    j.stands_in += ["non-Linux native archives (copies of the Linux archive)", "generated release notes",
                    "compatibility matrix"]
    env = clean_env(j.home)

    def tool(script, *args, extra=None):
        return command(j, [sys.executable, f"{SCRIPTS}/{script}", *args], {**env, **(extra or {})})

    with tarfile.open(source) as tar:
        top = tar.getmembers()[0].name.split("/")[0]
        tar.extractall(j.path("unpacked"), filter="tar")
    version = command(j, [j.path(f"unpacked/{top}/harklight-agent"), "--version"], env).stdout.split()[-1]
    tag = f"v{version}"
    commit = PUBLIC_COMMIT
    run_id = "4242"
    empty = write_json(j.path("empty-allowlist.json"), {"entries": []})

    # ---- Check A on a package whose README names an internal record: blocked,
    # and suppressed only by an exact, approved allowlist entry.
    dirty_dir = j.path(f"dirty/{top}")
    shutil.copytree(j.path(f"unpacked/{top}"), dirty_dir)
    record = "wi_0123abcd"
    with open(f"{dirty_dir}/README.md", "a") as f:
        f.write(f"\nTracked internally as {record}.\n")
    dirty = j.path(f"harklight-agent-{version}-{NATIVE}.dirty.tar.gz")
    with tarfile.open(dirty, "w:gz") as tar:
        tar.add(dirty_dir, arcname=top)
    dirty_inventory = j.path("dirty.inventory.json")
    done = tool("customer_boundary.py", dirty, "--source-commit", commit, "--output", dirty_inventory)
    j.equal(done.returncode, 0, "the changed package's customer text is inventoried")
    blocked = j.path("dirty.check-a.json")
    done = tool("check_customer_references.py", dirty_inventory, "--output", blocked, "--allowlist", empty)
    findings = load(blocked)["findings"]
    j.check(done.returncode == 1 and not load(blocked)["clean"] and
            any(f["file"] == "README.md" and f["quote"] == record and not f["allowlisted"] for f in findings),
            "Check A blocks a README that names an internal record identifier")
    approval = {"file": "README.md", "quote": record, "reason": "E2E fixture", "approved_by": "e2e release owner"}
    near = write_json(j.path("near-allowlist.json"), {"entries": [{**approval, "quote": "wi_0123abce"}]})
    done = tool("check_customer_references.py", dirty_inventory, "--output", j.path("near.check-a.json"), "--allowlist", near)
    j.check(done.returncode == 1 and not load(j.path("near.check-a.json"))["clean"],
            "an allowlist entry for a different quote does not suppress the finding")
    unapproved = write_json(j.path("unapproved-allowlist.json"),
                            {"entries": [{k: v for k, v in approval.items() if k != "approved_by"}]})
    done = tool("check_customer_references.py", dirty_inventory, "--output", j.path("unapproved.check-a.json"),
                "--allowlist", unapproved)
    j.check(done.returncode != 0 and not os.path.exists(j.path("unapproved.check-a.json")),
            "an allowlist entry without an approver is refused and writes no report")
    exact = write_json(j.path("exact-allowlist.json"), {"entries": [approval]})
    done = tool("check_customer_references.py", dirty_inventory, "--output", j.path("exact.check-a.json"), "--allowlist", exact)
    suppressed = load(j.path("exact.check-a.json"))
    j.check(done.returncode == 0 and suppressed["clean"] and
            all(f["allowlisted"] and f["approval"] == approval for f in suppressed["findings"]),
            "only the exact approved entry suppresses the finding, and the report carries the approval")

    # ---- Preparation: four archives, inventories from each, checksums, formula, seal.
    payload = j.path("prepared")
    os.makedirs(payload)
    names = [f"harklight-agent-{version}-{target}.tar.gz" for target in TARGETS]
    for name in names:
        shutil.copyfile(source, f"{payload}/{name}")
    sums = {name: sha256(f"{payload}/{name}") for name in names}
    with open(f"{payload}/SHA256SUMS", "w") as f:
        f.writelines(f"{sums[name]}  {name}\n" for name in names)
    formula = command(j, [sys.executable, f"{SCRIPTS}/write_homebrew_formula.py"], {
        **env, "VERSION": version, "OUT": f"{payload}/harklight-agent.rb",
        **{f"SHA_{target.upper().replace('-', '_')}": sums[f"harklight-agent-{version}-{target}.tar.gz"]
           for target in TARGETS}})
    j.equal(formula.returncode, 0, "the release formula is written for the four archives")
    with open(f"{payload}/release-notes.md", "w") as f:
        f.write(f"Harklight Agent {version}.\n\nWorks with the Harklight Server releases listed in compatibility.json.\n\n"
                f"Release page: {GITHUB}/releases/tag/{tag}\n\n"
                f"**Full Changelog**: {GITHUB}/compare/{PREVIOUS_TAG}...{tag}\n")
    write_json(f"{payload}/compatibility.json", {"agent": version, "servers": ["stand-in"]})
    unsealed = j.path("unsealed")
    os.makedirs(unsealed)
    for name in names:
        inventory = f"{payload}/{name}.inventory.json"
        done = tool("customer_boundary.py", f"{payload}/{name}", "--source-commit", commit, "--output", inventory)
        j.equal(done.returncode, 0, f"customer text is inventoried from {name}")
        texts = load(inventory)["texts"]
        j.check("README.md" in texts and "harklight-agent --help" in texts and
                any(k.startswith("harklight-agent skill --harness ") for k in texts),
                f"the {name} inventory has the README, command help and bundled skills")
        if name.endswith(f"-{NATIVE}.tar.gz"):
            customer_text_reads_correctly(j, name, texts)
        shutil.copyfile(inventory, f"{unsealed}/{name}.inventory.json")
        # Native-build diagnostics are not prepared release payload. Keep them
        # outside it so sealing cannot bind a report rewritten after enrichment.
        built_a = f"{unsealed}/{name}.check-a.json"
        done = tool("check_customer_references.py", inventory, "--output", built_a)
        j.check(done.returncode == 0 and load(built_a)["clean"],
                f"Check A on the built {name} is clean with the tag's allowlist")

    def seal():
        return tool("verify_customer_boundary.py", "seal", "--payload", payload, "--tag", tag,
                    "--source-commit", commit, "--prepare-run-id", run_id)
    j.equal(seal().returncode, 0, "preparation seals the archives, inventories and release text")
    proof = load(f"{payload}/customer-boundary-proof.json")
    j.check(set(names) | {"SHA256SUMS", "release-notes.md", "harklight-agent.rb", "compatibility.json"} <= set(proof["files"]),
            "the proof binds every archive and release text surface")
    for name in names:
        inventory = f"{payload}/{name}.inventory.json"
        sealed = load(inventory)
        j.check("release/release-notes.md" in sealed["texts"] and sealed["release_files"] == sums,
                f"the sealed {name} inventory carries the frozen release text and asset digests")
        j.equal(sealed["release_context"], {"tag": tag, "source_commit": commit},
                f"the sealed {name} inventory names its candidate tag and source commit")
        done = tool("check_customer_references.py", inventory, "--output", f"{inventory}.check-a.json")
        sealed_a = load(f"{inventory}.check-a.json")
        j.check(done.returncode == 0 and sealed_a["clean"],
                f"Check A on the sealed {name} inventory, release text included, is clean")
        runtime = {r["quote"]: r for r in sealed_a["runtime_references"] if r["file"] == "release/release-notes.md"}
        compare = runtime.get(f"{GITHUB}/compare/{PREVIOUS_TAG}...{tag}") or {}
        page = runtime.get(f"{GITHUB}/releases/tag/{tag}") or {}
        j.check(compare.get("resolved_url") == f"{GITHUB}/compare/{PREVIOUS_TAG}...{commit}",
                f"the {name} notes' pre-tag compare link is checked against the sealed source commit")
        j.check(page.get("source_commit") == commit and "sealed release notes" in page.get("reason", ""),
                f"the {name} notes' candidate release page resolves to the sealed notes")

    # A compare link to a tag other than the candidate is fetched as it stands and blocks.
    stray_tag = "v99.0.0-e2e"
    stray = load(f"{payload}/{names[0]}.inventory.json")
    stray["texts"]["release/release-notes.md"] += f"\nCompare: {GITHUB}/compare/{PREVIOUS_TAG}...{stray_tag}\n"
    stray_path = write_json(j.path("stray.inventory.json"), stray)
    done = tool("check_customer_references.py", stray_path, "--output", j.path("stray.check-a.json"))
    j.check(done.returncode == 1 and any(f["quote"] == f"{GITHUB}/compare/{PREVIOUS_TAG}...{stray_tag}"
                                         for f in load(j.path("stray.check-a.json"))["findings"]),
            "a compare link to a tag that is not the candidate is not resolved to the source commit and blocks")

    # ---- Publication consumes sealed Check A reports without a reader report.
    # The release owner's publish form asks only for the prepare run, and its
    # gate step runs the same verify command this journey runs.
    with open(f"{REPO}/.github/workflows/release.yml") as f:
        workflow = f.read()
    dispatch = workflow[workflow.index("workflow_dispatch:"):workflow.index("\npermissions:")]
    gate = [line.strip() for line in workflow.splitlines() if "verify_customer_boundary.py verify" in line]
    j.check("reader" not in dispatch.lower() and "prepare_run_id:" in dispatch,
            "the publish form asks for the prepare run and no reader report")
    j.check(len(gate) == 1 and "report" not in gate[0] and
            all(flag in gate[0] for flag in ("--payload dist", "--tag", "--source-commit", "--prepare-run-id")),
            "publication's gate step verifies the sealed payload with no reader report argument")

    def verify(prepare_run=run_id, candidate_tag=tag, source_commit=commit):
        return tool("verify_customer_boundary.py", "verify", "--payload", payload, "--tag", candidate_tag,
                    "--source-commit", source_commit, "--prepare-run-id", prepare_run)

    def refused(done, reason, what):
        j.check(done.returncode != 0 and "succeeded" not in done.stdout and reason in done.stderr,
                f"publication refuses {what} ({reason!r})")

    refused(verify(), "Prepared proof omits Check A", "Check A reports that were not sealed")
    j.equal(seal().returncode, 0, "preparation seals the clean Check A reports")
    done = verify()
    j.check(done.returncode == 0 and "verify succeeded" in done.stdout,
            "publication accepts sealed clean Check A with no reader report")
    refused(verify(prepare_run="4243"), "Prepared proof differs", "another prepare run")
    refused(verify(candidate_tag="v0.0.0-e2e"), "Prepared proof differs", "another tag")
    refused(verify(source_commit="0" * 40), "Prepared proof differs", "another source commit")

    # Snapshot the sealed payload's exact bytes so every fixture below is undone byte for byte.
    frozen = {}
    for name in os.listdir(payload):
        with open(f"{payload}/{name}", "rb") as f:
            frozen[name] = f.read()

    def restore():
        for name in set(os.listdir(payload)) - set(frozen):
            os.remove(f"{payload}/{name}")
        for name, data in frozen.items():
            with open(f"{payload}/{name}", "wb") as f:
                f.write(data)

    proof_path = f"{payload}/customer-boundary-proof.json"
    try:
        os.remove(proof_path)
        refused(verify(), "customer-boundary-proof.json", "a prepared payload with no seal")
        restore()

        report_path = f"{payload}/{names[0]}.inventory.json.check-a.json"
        os.remove(report_path)
        refused(verify(), os.path.basename(report_path),
                "a prepared payload missing a sealed Check A report")
        restore()

        tampered = {
            names[0]: f"Archive checksum differs: {names[0]}",
            "release-notes.md": "Prepared bytes differ from proof: release-notes.md",
            "harklight-agent.rb": "Prepared bytes differ from proof: harklight-agent.rb",
            names[0] + ".inventory.json": f"Prepared bytes differ from proof: {names[0]}.inventory.json",
            names[0] + ".inventory.json.check-a.json":
                f"Prepared bytes differ from proof: {names[0]}.inventory.json.check-a.json",
        }
        for name, reason in tampered.items():
            with open(f"{payload}/{name}", "ab") as f:
                f.write(b"Changed after sealing.\n")
            refused(verify(), reason, f"tampered prepared bytes: {name}")
            restore()

        clean_a = load(report_path)
        write_json(report_path, {**clean_a, "clean": False})
        j.equal(seal().returncode, 0, "the blocked Check A fixture is sealed")
        refused(verify(), f"Check A failed or differs from sealed native inventory: {names[0]}",
                "a sealed blocked Check A")
        restore()
        write_json(report_path, {**clean_a, "inventory_sha256": "0" * 64})
        j.equal(seal().returncode, 0, "the stale Check A fixture is sealed")
        refused(verify(), f"Check A failed or differs from sealed native inventory: {names[0]}",
                "Check A for another inventory")
    finally:
        restore()
    if verify().returncode != 0:
        raise Failed("restoring the frozen output did not restore the prepared payload")

# The org's machine names are private and this repository is public, so IN-01f
# reads them at run time from a file the runner supplies, one name per line.
# Their values never appear in this source, the journey's log or its evidence.
PRIVATE_HOSTS = "HARKLIGHT_E2E_PRIVATE_HOSTS"


def machine_names(j):
    """IN-01f: every org machine name planted in the customer archive's README is blocked by Check A."""
    source = archive("HARKLIGHT_E2E_AGENT_PACKAGE")
    listed = os.environ.get(PRIVATE_HOSTS)
    if not listed or not os.path.isfile(listed):
        raise NotRun(f"set {PRIVATE_HOSTS} to the runner's private file of org machine names")
    with open(listed) as f:
        hosts = [line.strip() for line in f if line.strip() and not line.startswith("#")]
    if not hosts:
        raise NotRun(f"{PRIVATE_HOSTS} names no machine")
    env = clean_env(j.home)

    def quiet(script, *args):
        # Log the exit only: the scratch inventory and report hold the planted names.
        j.log(f"$ {script} (arguments and output withheld: they name private machines)")
        done = subprocess.run([sys.executable, f"{SCRIPTS}/{script}", *map(str, args)], env=env,
                              capture_output=True, text=True, timeout=300, stdin=subprocess.DEVNULL)
        j.log(f"  exit {done.returncode}")
        return done

    with tarfile.open(source) as tar:
        top = tar.getmembers()[0].name.split("/")[0]
        tar.extractall(j.path("unpacked"), filter="tar")
    empty = write_json(j.path("empty-allowlist.json"), {"entries": []})
    # A customer's README mentions each machine the way a person writes it: capitalised,
    # upper case or lower case, and followed by punctuation. No link is planted, so Check A
    # looks nothing up for these names.
    forms = [lambda h: h.capitalize(), lambda h: h.upper(), lambda h: h.lower()]
    dirty_dir = j.path(f"hosts/{top}")
    shutil.copytree(j.path(f"unpacked/{top}"), dirty_dir)
    planted = []
    with open(f"{dirty_dir}/README.md", "a") as f:
        for i, host in enumerate(hosts):
            form = forms[i % len(forms)](host)
            planted.append(form)
            f.write(f"\nRun the Agent on {form}, then check it from {form}.local.\n")
    dirty = j.path(f"{top}.hosts.tar.gz")
    with tarfile.open(dirty, "w:gz") as tar:
        tar.add(dirty_dir, arcname=top)
    inventory = j.path("hosts.inventory.json")
    done = quiet("customer_boundary.py", dirty, "--source-commit", PUBLIC_COMMIT, "--output", inventory)
    j.equal(done.returncode, 0, "the changed package's customer text is inventoried")
    report = j.path("hosts.check-a.json")
    done = quiet("check_customer_references.py", inventory, "--output", report, "--allowlist", empty)
    result = load(report) if os.path.exists(report) else {}
    j.check(done.returncode == 1 and result.get("clean") is False,
            f"Check A blocks a README naming the {len(hosts)} org machines")
    reported = {f["quote"] for f in result.get("findings", [])
                if f["file"] == "README.md" and f["reason"] == "Internal host name in shipped text"
                and not f["allowlisted"]}
    missed = [i + 1 for i, form in enumerate(planted) if form not in reported]
    j.check(not missed, f"every planted machine name is reported in README.md, in any letter case"
                        + (f" (missed entry {', '.join(map(str, missed))} of {PRIVATE_HOSTS})" if missed else ""))
    # Whole tokens only: a machine name inside a longer word is not that machine.
    longer = [f"{host.lower()}zz" for host in hosts]
    near_dir = j.path(f"near/{top}")
    shutil.copytree(j.path(f"unpacked/{top}"), near_dir)
    with open(f"{near_dir}/README.md", "a") as f:
        f.write("\n" + " ".join(longer) + "\n")
    near = j.path(f"{top}.near.tar.gz")
    with tarfile.open(near, "w:gz") as tar:
        tar.add(near_dir, arcname=top)
    near_inventory = j.path("near.inventory.json")
    j.equal(quiet("customer_boundary.py", near, "--source-commit", PUBLIC_COMMIT, "--output",
                  near_inventory).returncode, 0, "the longer-word package's customer text is inventoried")
    near_report = j.path("near.check-a.json")
    quiet("check_customer_references.py", near_inventory, "--output", near_report, "--allowlist", empty)
    flagged = [f for f in load(near_report)["findings"] if f["reason"] == "Internal host name in shipped text"]
    j.check(not flagged, "a word that only contains a machine name is not reported as one")


JOURNEYS = [
    Journey("IN-01e the release gate publishes only sealed prepared archives with clean Check A",
            ["install"], release_gate),
    Journey("IN-01f Check A blocks every org machine name planted in the customer archive",
            ["install"], machine_names),
]
