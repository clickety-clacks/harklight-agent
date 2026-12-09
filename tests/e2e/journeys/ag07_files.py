"""AG-07 Files: upload, attach, download with its digest, discard, size cap."""
import hashlib
import json
import os

from . import Journey

CAP = 64 * 1024


def run(j):
    agent, phone = j.agent(), j.device()
    data = os.urandom(200_000)
    digest = hashlib.sha256(data).hexdigest()
    source = j.path("report.bin", data)

    uploaded = agent.ok("file-upload", "--file", source, "--content-type", "application/pdf")["response"]
    j.equal((uploaded["name"], uploaded["size"], uploaded["sha256"]), ("report.bin", len(data), digest),
            "upload reports the name, size and digest of the exact bytes")

    note = j.path("note.txt", "beside it")
    sent = j.send(agent, "--reply", "--file-id", uploaded["file_id"], "--file", note)
    files = j.item(phone, sent.item)["files"]
    j.equal([f["name"] for f in files], ["report.bin", "note.txt"],
            "an existing upload attaches before the files sent with the message")
    j.equal(files[0]["content_type"], "application/pdf", "with the content type given")

    def download(client, file_id, name):
        out = j.path(name)
        got = client.ok("file-get", "--file-id", file_id, "--output", out)
        with open(out, "rb") as f:
            return got, f.read()

    got, bytes_ = download(phone, files[0]["file_id"], "person-copy.bin")
    j.equal(bytes_, data, "the person downloads the same bytes")
    got, bytes_ = download(agent, files[0]["file_id"], "agent-copy.bin")
    j.equal(bytes_, data, "the sender downloads the same bytes")
    missing = j.path("missing.bin")
    agent.refused("file-get", "--file-id", "no-such-file", "--output", missing)
    j.check(not os.path.exists(missing), "a refused download writes no file")

    # The person attaches a file in Chat; the agent hears it, downloads and reports its use.
    photo = j.path("photo.bin", b"person bytes")
    phone.ok("person-reply", "--item-id", sent.item, "--text", "see this", "--file", photo)
    line, _ = j.listen_until(agent, lambda l: l["data"]["text"] == "see this", "the chat with a file",
                             "--session", sent.session, "--ack2")
    attached = line["data"]["files"][0]
    _, bytes_ = download(agent, attached["file_id"], "received.bin")
    j.equal(bytes_, b"person bytes", "the agent downloads the person's file")
    used = agent.ok("file-use", "--item-id", sent.item, "--entry-id", line["data"]["entry_id"],
                    "--file-id", attached["file_id"], "--transferred", "--used")
    j.equal(used["kind"], "committed", "file-use reports transfer and use")

    # The agent replies with a file.
    agent.ok("reply", "--item-id", sent.item, "--body", "fixed", "--file", note)
    entries = phone.ok("item-get", "--item-id", sent.item, "--entries")["entries"]["entries"]
    reply = next(e for e in entries if e.get("text") == "fixed")
    j.equal([f["name"] for f in reply["files"]], ["note.txt"], "the person sees the file on the reply")

    # A progress update keeps the attachments.
    progress = agent.ok("send", "--session", "new", "--sender-id", j.sender(), "--type", "progress",
                        "--title", j.unique("Job"), "--progress", "5", "--progress-stage", "run", "--file", note)
    agent.ok("progress", "--session", progress["session_handle"], "--request", progress["item_id"],
             "--percent", "50", "--stage", "run")
    j.equal([f["name"] for f in j.item(phone, progress["item_id"])["files"]], ["note.txt"],
            "a progress update keeps the attachments")
    # Revise can keep, replace or clear them.
    agent.ok("revise", "--item-id", sent.item, "--base-revision", "1", "--title", sent.title, "--clear-files")
    j.equal(j.item(phone, sent.item)["files"], [], "revise --clear-files removes them")

    # A file the person uploads keeps its content type, on the entry and the download.
    picture = j.path("pic.png", b"png bytes")
    handle = phone.ok("file-upload", "--file", picture, "--content-type", "image/png")["response"]["file_id"]
    twin = phone.ok("file-upload", "--file", picture)["response"]["file_id"]
    posted = phone.ok("person-reply", "--item-id", sent.item, "--text", "Picture", f"--file-id={handle}")
    served = posted["response"]["entry"]["files"][0]
    j.equal(served["content_type"], "image/png", "the reply carries the uploaded content type")
    j.check(served["file_id"] != handle, "an attached upload is downloaded under its own ID")
    entries = phone.ok("item-get", "--item-id", sent.item, "--entries")["entries"]["entries"]
    j.equal([(f["file_id"], f["content_type"]) for e in entries if e.get("text") == "Picture" for f in e["files"]],
            [(served["file_id"], "image/png")], "and so does the conversation")
    status, got = j.device_request(phone, "GET", f"/v2/files/{served['file_id']}", raw=True)
    j.equal((status, got, j.response_headers["content-type"], j.response_headers["content-disposition"]),
            (200, b"png bytes", "image/png", None), "a device downloads it inline, as the type it was uploaded with")

    # An attached upload cannot be discarded, even after a restart; an unused one beside it can.
    j.fixture("stop")
    j.fixture("start")
    closed = phone.refused("discard-uploads", f"--file-id={handle}")
    j.equal(closed.json["error"], "already_closed", "an attached upload cannot be discarded")
    j.equal(phone.ok("discard-uploads", f"--file-id={twin}")["kind"], "committed", "an unused upload can")
    j.equal(download(phone, served["file_id"], "after.png")[1], b"png bytes", "the attached file is still there")

    # A discarded upload cannot be attached. (An upload ID is never itself a download ID.)
    gone = phone.ok("file-upload", "--file", picture)["response"]["file_id"]
    phone.ok("discard-uploads", f"--file-id={gone}")
    phone.refused("person-reply", "--item-id", sent.item, "--text", "With a discarded file", f"--file-id={gone}")
    entries = phone.ok("item-get", "--item-id", sent.item, "--entries")["entries"]
    j.check("With a discarded file" not in json.dumps(entries), "nothing of it reaches the conversation")

    # A revision answering Chat keeps the current files, can carry some by ID, and can clear them.
    other = j.path("other.txt", b"the other one")
    kept = j.send(agent, "--reply", "--file", note, "--file", other)
    asked = phone.ok("person-reply", "--item-id", kept.item, "--text", "which version?")["response"]["entry"]["entry_id"]
    revised = agent.ok("revise", "--item-id", kept.item, "--base-revision", "1", "--title", kept.title + " v2",
                       f"--in-reply-to={asked}")["response"]
    j.equal((revised["entry"]["entry_id"], revised["entry"]["delivery"]["acted"]), (asked, True),
            "the result names the Chat it answers, now marked acted on")
    given = {f["name"]: f["file_id"] for f in revised["message"]["files"]}
    j.equal(sorted(given), ["note.txt", "other.txt"], "a revision that names no files keeps them")
    j.equal(download(agent, given["note.txt"], "agent-kept.txt")[1], b"beside it",
            "the agent downloads a kept file by the ID the result gave")
    follow = phone.ok("person-reply", "--item-id", kept.item, "--text", "thanks")["response"]["entry"]["entry_id"]
    current = {f["name"]: f["file_id"] for f in j.item(phone, kept.item)["files"]}
    j.equal(download(phone, current["note.txt"], "kept.txt")[1], b"beside it", "the person downloads it too")
    entries = phone.ok("item-get", "--item-id", kept.item, "--entries")["entries"]["entries"]
    j.equal([sorted(f["file_id"] for f in e["files"]) for e in entries if e["kind"] == "revision"],
            [sorted(current.values())], "the revision in the conversation carries them")
    j.check(follow in [e["entry_id"] for e in entries], "a later Chat is listed beside the revision")
    carried = agent.ok("revise", "--item-id", kept.item, "--base-revision", "2", "--title", kept.title + " v3",
                       f"--file-id={current['note.txt']}")["response"]
    j.equal(([f["name"] for f in carried["message"]["files"]], [f["name"] for f in j.item(phone, kept.item)["files"]]),
            (["note.txt"], ["note.txt"]), "a revision carries the file it names by ID, and not the other")
    cleared = agent.ok("revise", "--item-id", kept.item, "--base-revision", "3", "--title", kept.title + " v4",
                       "--clear-files")["response"]
    j.equal((cleared["message"]["files"], j.item(phone, kept.item)["files"]), ([], []), "and can clear them")

    # Discarding an upload that was never attached.
    spare = agent.ok("file-upload", "--file", note)["response"]["file_id"]
    done = agent.ok("discard-uploads", "--file-id", spare)
    j.equal(done["kind"], "committed", "an unattached upload is discarded")
    refused = agent.run("send", "--session", "new", "--sender-id", j.sender(), "--type", "fyi",
                        "--title", j.unique("Gone"), "--file-id", spare)
    j.check(refused.code != 0, "a discarded upload cannot be attached")
    kept = agent.ok("send", "--session", "new", "--sender-id", j.sender(), "--type", "fyi",
                    "--title", j.unique("Kept"), "--file", note)
    attached = j.item(phone, kept["item_id"])["files"][0]["file_id"]
    agent.run("discard-uploads", "--file-id", attached)
    j.equal(download(phone, attached, "still.txt")[1], b"beside it", "discarding does not remove an attached file")

    # Two uploads under one name cannot go on one message.
    twins = [agent.ok("file-upload", "--file", note)["response"]["file_id"] for _ in range(2)]
    title = j.unique("Twins")
    refused = agent.refused("send", "--session", "new", "--sender-id", j.sender(), "--type", "fyi", "--title", title,
                            "--file-id", twins[0], "--file-id", twins[1])
    j.equal((refused.json["error"], agent.ok("search", "--q", title)["items"]), ("invalid_field", []),
            "two files of one name are refused and nothing is sent")

    # The agent reports what happened to the person's file, once it has receipted the Chat.
    shared = j.send(agent, "--reply")
    posted = phone.ok("person-reply", "--item-id", shared.item, "--text", "attached", "--file", photo)
    entry = posted["response"]["entry"]
    turn = ["--item-id", shared.item, "--entry-id", entry["entry_id"]]
    report = ["file-use", *turn, "--file-id", entry["files"][0]["file_id"]]
    failed = [*report, "--not-transferred", "--reason", "read interrupted"]
    j.equal(agent.refused(*failed).json["error"], "not_found", "a file report needs the Chat receipted first")
    agent.ok("receipt", *turn)
    first = agent.ok(*failed)["response"]
    j.equal(first["transfer"], "not_transferred", "a failed transfer is recorded")
    j.equal(agent.ok(*failed)["response"]["duplicate"], True, "reporting it again is a duplicate")
    use = agent.ok(*report, "--used")["response"]
    kept_use = [(u["transfer"], u["use"]) for u in use["entry"]["delivery"]["file_uses"]]
    j.equal(kept_use, [("not_transferred", "used")], "use is recorded beside the failed transfer")
    conflict = agent.refused(*report, "--transferred", "--used")
    j.equal(conflict.json["error"], "already_closed", "a contradicting report is refused")

    # A revision that adds a file while answering Chat shows it everywhere the conversation is read.
    fixed = j.send(agent, "--reply")
    asked = phone.ok("person-reply", "--item-id", fixed.item, "--text", "send it")["response"]["entry"]["entry_id"]
    added = j.path("added.txt", b"revision attachment")
    done = agent.ok("revise", "--item-id", fixed.item, "--base-revision", "1", "--title", fixed.title,
                    "--file", added, f"--in-reply-to={asked}")["response"]
    j.equal([f["name"] for f in done["message"]["files"]], ["added.txt"], "the revision carries the new file")
    phone.ok("person-reply", "--item-id", fixed.item, "--text", "got it")

    def revision_files(entries):
        return [[f["name"] for f in e["files"]] for e in entries
                if e["kind"] == "revision" and e["item_id"] == fixed.item]

    def batch(client, path):
        status, got = j.device_request(client, "GET", path, headers={"accept": "application/json"})
        j.equal(status, 200, f"a change batch: {path}")
        return [c["data"] for c in got["changes"] if c["kind"] == "entry"]

    read = phone.ok("item-get", "--item-id", fixed.item, "--entries")["entries"]["entries"]
    j.equal(revision_files(read), [["added.txt"]], "the person's entries show it")
    file_id = next(e for e in read if e["kind"] == "revision")["files"][0]["file_id"]
    j.equal(download(phone, file_id, "added-copy.txt")[1], b"revision attachment", "and it downloads")
    j.equal(revision_files(batch(phone, "/v2/changes?after=0")), [["added.txt"]], "the person's changes carry it")
    j.equal(revision_files(agent.ok("message-entries", "--item-id", fixed.item)["entries"]), [["added.txt"]],
            "the agent's entries show it")
    j.equal(revision_files(batch(agent, "/v2/agent/changes?after=0")), [["added.txt"]],
            "and the agent's changes carry it")

    # A Server with an upload size cap refuses one file over it.
    name = j.extra_server("cap", "--env", f"ATTENTION_SERVER_UPLOAD_CAP_BYTES={CAP}")
    capped = j.agent(server=name)
    small = j.path("small.bin", b"s" * 1024)
    large = j.path("large.bin", b"l" * (CAP + 1))
    capped.ok("file-upload", "--file", small)
    over = capped.exits(1, "file-upload", "--file", large)
    j.check("upload cap" in over.text and "nothing was submitted" in over.text,
            "an upload over the published cap is refused before anything is submitted")

JOURNEYS = [Journey("AG-07 files", ["files"], run)]
