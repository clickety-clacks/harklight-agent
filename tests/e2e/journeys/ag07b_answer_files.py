"""AG-07b Files in answers: the person attaches files to a choice's note and to a
written answer; the agent sees them beside the answer and downloads them."""
import hashlib
import json
import os
import uuid

from harness import wait_until

from . import Journey, DoesNotApply
from .ag09_shared_groups import start, theirs
from .ag12_owners import device_id

SHARED = {"harklight-features": "shared_messages"}


def run(j):
    agent, phone = j.agent(), j.device()
    session = str(uuid.uuid4())
    picture = os.urandom(5_000)
    report = b"%PDF- report bytes"

    def stage(person, name, data, content_type):
        source = j.path(name, data)
        return person.ok("file-upload", "--file", source, "--content-type", content_type)["response"]["file_id"]

    def download(client, file_id, name, *scope):
        out = j.path(name)
        client.ok("file-get", *scope, "--file-id", file_id, "--output", out)
        with open(out, "rb") as f:
            return f.read()

    def answer(person, item, body, headers=None, server="main"):
        status, got = j.device_request(person, "POST", f"/v2/items/{item}/answer",
                                       {"request_revision": 1, **body}, headers, server=server)
        if status == 400 and got.get("error") == "invalid_field" and got.get("field") == "file_ids":
            raise DoesNotApply(f"Server {j.server(server)['version']} takes no files on an answer: {got}")
        j.equal(status, 200, f"the person's answer with files is accepted: {got}")
        return got

    def answered(line, item):
        return line["kind"] == "message" and line["data"]["item_id"] == item and \
            line["data"]["terminal"]["state"] == "answered"

    # A choice with a note, and two files beside it: an image and a document.
    chosen = j.send(agent, "--choice", "Approve", "--choice", "Hold", session=session)
    files = [stage(phone, "markup.png", picture, "image/png"), stage(phone, "report.pdf", report, "application/pdf")]
    got = answer(phone, chosen.item, {"choice": "choice-1", "comment": "See the marked-up image", "file_ids": files})
    if "files" not in got["item"].get("terminal", {}):
        raise DoesNotApply(f"Server {j.server()['version']} keeps no files on answers")

    line, _ = j.listen_until(agent, lambda l: answered(l, chosen.item), "the answer with files",
                             "--session", session, "--ack2")
    terminal = line["data"]["terminal"]
    j.equal((terminal["answer"], terminal["outcome"]["id"], terminal["outcome"]["note"]),
            ("Approve", "choice-1", "See the marked-up image"), "the agent hears the choice and its note")
    heard = terminal["files"]
    j.equal([(f["name"], f["size"], f["sha256"], f.get("content_type")) for f in heard],
            [("markup.png", len(picture), hashlib.sha256(picture).hexdigest(), "image/png"),
             ("report.pdf", len(report), hashlib.sha256(report).hexdigest(), "application/pdf")],
            "listen shows both files beside the answer, with their names, sizes, digests and types")
    j.equal(download(agent, heard[0]["file_id"], "got-markup.png"), picture, "the agent downloads the image")
    j.equal(download(agent, heard[1]["file_id"], "got-report.pdf"), report, "and the document")

    got = agent.ok("message-get", "--item-id", chosen.item)["message"]["terminal"]
    j.equal((got["outcome"]["note"], got["files"]), ("See the marked-up image", heard),
            "message-get keeps the files beside the answer")
    rows = agent.lines("read", "--session", session, "--snapshot")
    caught = [r["data"]["terminal"] for r in rows if r.get("kind") == "message"
              and r["data"].get("item_id") == chosen.item and r["data"].get("terminal")]
    j.check(caught and caught[-1].get("files") == heard, "read catches up with the same files")
    j.equal(j.item(phone, chosen.item)["terminal"]["files"], heard, "and the person's item shows them")

    # A written answer with a file.
    written = j.send(agent, "--reply", session=session)
    note = stage(phone, "notes.txt", b"written attachment", "text/plain")
    answer(phone, written.item, {"comment": "Answer in words, file attached", "file_ids": [note]})
    line, _ = j.listen_until(agent, lambda l: answered(l, written.item), "the written answer with a file",
                             "--session", session, "--ack2")
    terminal = line["data"]["terminal"]
    j.equal((terminal["answer"], [f["name"] for f in terminal["files"]]),
            ("Answer in words, file attached", ["notes.txt"]), "a written answer carries its file")
    j.equal(download(agent, terminal["files"][0]["file_id"], "got-notes.txt"), b"written attachment",
            "and it downloads")

    # An answer without files has no files.
    plain = j.send(agent, "--reply", session=session)
    phone.ok("answer", "--item-id", plain.item, "--request-revision", "1", "--comment", "No attachments")
    line, _ = j.listen_until(agent, lambda l: answered(l, plain.item), "the answer without files",
                             "--session", session, "--ack2")
    j.check("files" not in line["data"]["terminal"], "an answer without files shows none")

    # A shared request: the recipient's answer files reach the sender's agent.
    name = j.extra_server("answer-files", "--env", "ATTENTION_SERVER_SHARED_MESSAGES=1", people="owner,alice")
    sender = j.agent(server=name)
    if not sender.ok("capabilities")["shared_messages"]:
        raise DoesNotApply(f"Server {j.server(name)['version']} does not offer shared messages")
    alice = j.device("alice", server=name, person="alice")
    sent = sender.ok("send", "--session", "new", "--sender-id", j.sender(), "--type", "request",
                     "--title", j.unique("Shared answer files"), "--choice", "Yes", "--choice", "No",
                     "--person-id", j.server(name)["people"]["alice"]["person_id"])
    shared = sent["session_handle"]
    place = sender.ok("read", "--session", shared, "--shared", "--pending", "--prepare")
    hers = wait_until(lambda: theirs(alice, sent["item_id"]), "the shared request in alice's inbox")
    staged = stage(alice, "shared.png", picture, "image/png")
    answer(alice, hers, {"choice": "choice-1", "comment": "Shared note with an image", "file_ids": [staged]},
           SHARED, server=name)
    cursor = {"after": place["rev"], "continuation": place["continuation"]}

    def heard_shared():
        lines = sender.lines("read", "--session", shared, "--shared", "--ack2",
                             "--after", cursor["after"], "--continuation", cursor["continuation"])
        for l in lines:
            cursor["after"] = l.get("rev", cursor["after"])
            cursor["continuation"] = l.get("continuation", cursor["continuation"])
        return next((l for l in lines if l.get("kind") == "answer"
                     and l["data"].get("item_id") == sent["item_id"]), None)

    line = wait_until(heard_shared, "the shared answer with a file")
    files = line["data"]["terminal"]["files"]
    j.equal([f["name"] for f in files], ["shared.png"], "the shared answer event carries the file on its terminal")
    j.equal(download(sender, files[0]["file_id"], "got-shared.png", "--shared"), picture,
            "and the sender's agent downloads it")
    got = sender.ok("message-get", "--item-id", sent["item_id"], "--shared")["message"]["terminal"]
    j.equal([f["file_id"] for f in got["files"]], [f["file_id"] for f in files],
            "message-get on the shared request keeps the same file")


def answered_files(value):
    """Every answered terminal's files anywhere in a read, in order."""
    found = []
    if isinstance(value, dict):
        if value.get("state") == "answered" and "files" in value:
            found.append(value["files"])
        for v in value.values():
            found += answered_files(v)
    elif isinstance(value, list):
        for v in value:
            found += answered_files(v)
    return found


def more(j):
    """AG-07c: answer files through a keyed retry, both change feeds, the person's download and a
    restart; empty and discarded file lists; shared answers after the sender closes Chat."""
    agent, phone = j.agent(), j.device()
    picture = os.urandom(4096)
    sketch = j.path("marked up.png", picture)

    def stage(person):
        return person.ok("file-upload", "--file", sketch, "--content-type", "image/png")["response"]["file_id"]

    def answer(person, item, body, key=None, headers=None, server="main"):
        headers = {**(headers or {}), **({"idempotency-key": key} if key else {})}
        return j.device_request(person, "POST", f"/v2/items/{item}/answer", {"request_revision": 1, **body},
                                headers, server=server)

    def person_download(person, file_id, headers=None, server="main"):
        return j.device_request(person, "GET", f"/v2/files/{file_id}", headers=headers, raw=True, server=server)

    def changes(client, path, item):
        status, got = j.device_request(client, "GET", path, headers={"accept": "application/json"})
        j.equal(status, 200, f"a change batch: {path}")
        return answered_files([c for c in got["changes"] if item in json.dumps(c)])

    # A choice with a note and a file, sent twice under one key.
    chosen = j.send(agent, "--choice", "Ship", "--choice", "Hold")
    key, body = str(uuid.uuid4()), {"choice": "choice-1", "comment": "See the sketch", "file_ids": [stage(phone)]}
    first = answer(phone, chosen.item, body, key)
    if first[0] == 400 and first[1].get("error") == "invalid_field" and first[1].get("field") == "file_ids":
        raise DoesNotApply(f"Server {j.server()['version']} takes no files on an answer: {first[1]}")
    j.equal(first[0], 200, f"a choice with a note and a file is accepted: {first[1]}")
    j.equal(answer(phone, chosen.item, body, key), first, "the same answer sent again with its key replays the first")
    shown = j.item(phone, chosen.item)["terminal"]["files"]
    j.equal([(f["name"], f["content_type"], f["sha256"]) for f in shown],
            [("marked up.png", "image/png", hashlib.sha256(picture).hexdigest())], "the person's item shows one file")
    j.equal(person_download(phone, shown[0]["file_id"]), (200, picture), "the person downloads the exact bytes")
    j.equal([[f["name"] for f in fs] for fs in changes(phone, "/v2/changes?after=0", chosen.item)][-1:],
            [["marked up.png"]], "the person's change feed carries the file on the answer")
    j.equal([[f["name"] for f in fs] for fs in changes(agent, "/v2/agent/changes?after=0", chosen.item)][-1:],
            [["marked up.png"]], "and so does the agent's")

    # After a restart the file is still on the answer, and still downloads.
    j.fixture("stop")
    j.fixture("start")
    after = j.item(phone, chosen.item)["terminal"]["files"]
    j.equal([f["file_id"] for f in after], [f["file_id"] for f in shown], "after a restart the answer keeps its file")
    j.equal(person_download(phone, after[0]["file_id"]), (200, picture), "and it still downloads")

    # A Request sent without a session, answered with a file from another of the person's devices:
    # removing that device keeps the file on the answer for the person's other device and the agent,
    # whether the device goes before or after a restart.
    def sessionless():
        sent = agent.ok("send", "--sender-id", j.sender(), "--type", "request",
                        "--title", j.unique("No session"), "--choice", "Ship", "--choice", "Hold")
        j.check(sent.get("kind") == "committed" and not sent.get("session_handle"),
                f"a Request without a session is sent: {sent}")
        return sent["item_id"]

    def answer_from_other_device(label, words):
        item, other = sessionless(), j.device(label)
        status, got = answer(other, item, {"choice": "choice-1", "comment": words, "file_ids": [stage(other)]})
        j.equal(status, 200, f"the answer with a file from the {label} is accepted: {got}")
        return item, other, got["item"]["terminal"]["files"][0]["file_id"]

    def still_there(item, file_id, words):
        files = j.item(phone, item)["terminal"]["files"]
        j.equal([(f["file_id"], f["sha256"]) for f in files], [(file_id, hashlib.sha256(picture).hexdigest())],
                f"the person's other device still sees the file on the answer ({words})")
        j.equal(person_download(phone, file_id), (200, picture), f"and downloads the exact bytes ({words})")
        heard = agent.ok("message-get", "--item-id", item)["message"]["terminal"]["files"]
        j.equal([f["file_id"] for f in heard], [file_id], f"the agent's read keeps the file ({words})")
        out = j.path(f"agent-{uuid.uuid4().hex}.png")
        agent.ok("file-get", "--file-id", file_id, "--output", out)
        with open(out, "rb") as f:
            j.equal(f.read(), picture, f"and the agent downloads the exact bytes ({words})")

    early, tablet, early_file = answer_from_other_device("tablet", "Answered on the tablet")
    j.fixture("owner", "revoke-device", "--device", device_id(tablet))
    still_there(early, early_file, "the answering device removed")
    late, laptop, late_file = answer_from_other_device("laptop", "Answered on the laptop")
    j.fixture("stop")
    j.fixture("start")
    still_there(early, early_file, "after a restart")
    j.fixture("owner", "revoke-device", "--device", device_id(laptop))
    still_there(late, late_file, "the answering device removed after a restart")
    j.fixture("stop")
    j.fixture("start")
    still_there(late, late_file, "after another restart")

    # A choice with a note and no files, and an empty file list, read as before.
    for words in ({"choice": "choice-2", "comment": "later"}, {"choice": "choice-1", "file_ids": []}):
        plain = j.send(agent, "--choice", "Ship", "--choice", "Hold")
        j.equal(answer(phone, plain.item, words)[0], 200, f"an answer {json.dumps(words)} is accepted")
        j.check("files" not in j.item(phone, plain.item)["terminal"]
                and not changes(agent, "/v2/agent/changes?after=0", plain.item),
                f"and has no files on the person's item or the agent's change feed ({json.dumps(words)})")

    # A discarded upload cannot go on an answer, and the request stays open.
    gone = stage(phone)
    phone.ok("discard-uploads", f"--file-id={gone}")
    left = j.send(agent, "--choice", "Ship", "--choice", "Hold")
    j.check(answer(phone, left.item, {"comment": "with a discarded file", "file_ids": [gone]})[0] >= 400,
            "an answer naming a discarded upload is refused")
    j.check(j.item(phone, left.item).get("terminal") is None, "and the request stays open")

    # Shared requests: a choice with a note and a file after the sender closes Chat, and a written answer.
    name, sender, people, devices = start(j, "answer-files-more")

    def shared_send():
        return sender.ok("send", "--session", "new", "--sender-id", j.sender(), "--type", "request",
                         "--title", j.unique("Shared files"), "--choice", "Yes", "--choice", "No",
                         "--person-id", people["alice"], "--person-id", people["bob"])["item_id"]

    def shared_answer(person, sent, body, words):
        item = wait_until(lambda: theirs(person, sent), f"the shared request in {person.name}'s inbox")
        status, got = answer(person, item, {**body, "file_ids": [stage(person)]}, headers=SHARED, server=name)
        j.equal(status, 200, f"a shared answer with a file is accepted ({words}): {got}")
        files = answered_files(person.ok("item-get", "--item-id", item, "--shared")["item"])
        j.equal([f["name"] for f in files[-1]] if files else None, ["marked up.png"],
                f"{person.name} sees the file on the answer")
        j.equal(person_download(person, files[-1][0]["file_id"], SHARED, name), (200, picture),
                f"{person.name} downloads the exact bytes")
        read = sender.ok("message-get", "--item-id", sent, "--shared")
        heard = answered_files(read)
        j.check(words in json.dumps(read) and heard and [f["name"] for f in heard[-1]] == ["marked up.png"],
                f"the sender reads the words unchanged with the file ({words})")
        j.equal(person_download(sender, heard[-1][0]["file_id"], SHARED, name), (200, picture),
                "and downloads the exact bytes")

    closed = shared_send()
    j.equal(sender.ok("chat-close", "--item-id", closed)["kind"], "committed", "the sender closes Chat")
    shared_answer(devices["alice"], closed, {"choice": "choice-1", "comment": "Marked up after Chat closed"},
                  "Marked up after Chat closed")
    shared_answer(devices["bob"], shared_send(), {"comment": "Written with a sketch"}, "Written with a sketch")
    plain = shared_send()
    devices["alice"].ok("answer", "--item-id", wait_until(lambda: theirs(devices["alice"], plain), "the request"),
                        "--shared", "--request-revision", "1", "--choice", "choice-2")
    j.equal(answered_files(sender.ok("message-get", "--item-id", plain, "--shared")), [],
            "a shared answer without files has none")


JOURNEYS = [Journey("AG-07b answer files", ["files"], run),
            Journey("AG-07c answer files: retries, feeds, restart, shared after Chat closes", ["files", "shared-groups"],
                    more)]
