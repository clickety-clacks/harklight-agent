"""AG-07 Files: upload, attach, download with its digest, discard, size cap."""
import hashlib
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
    sent = j.send(agent, "--reply", f"--file-id={uploaded['file_id']}", "--file", note)
    files = j.item(phone, sent.item)["files"]
    j.equal([f["name"] for f in files], ["report.bin", "note.txt"],
            "an existing upload attaches before the files sent with the message")
    j.equal(files[0]["content_type"], "application/pdf", "with the content type given")

    def download(client, file_id, name):
        out = j.path(name)
        got = client.ok("file-get", f"--file-id={file_id}", "--output", out)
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
                    f"--file-id={attached['file_id']}", "--transferred", "--used")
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

    # Discarding an upload that was never attached.
    spare = agent.ok("file-upload", "--file", note)["response"]["file_id"]
    done = agent.ok("discard-uploads", f"--file-id={spare}")
    j.equal(done["kind"], "committed", "an unattached upload is discarded")
    refused = agent.run("send", "--session", "new", "--sender-id", j.sender(), "--type", "fyi",
                        "--title", j.unique("Gone"), f"--file-id={spare}")
    j.check(refused.code != 0, "a discarded upload cannot be attached")
    kept = agent.ok("send", "--session", "new", "--sender-id", j.sender(), "--type", "fyi",
                    "--title", j.unique("Kept"), "--file", note)
    attached = j.item(phone, kept["item_id"])["files"][0]["file_id"]
    agent.run("discard-uploads", f"--file-id={attached}")
    j.equal(download(phone, attached, "still.txt")[1], b"beside it", "discarding does not remove an attached file")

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
