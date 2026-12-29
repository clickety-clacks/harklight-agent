"""AG-07b Files in answers: the person attaches files to a choice's note and to a
written answer; the agent sees them beside the answer and downloads them."""
import hashlib
import os
import uuid

from harness import wait_until

from . import Journey, DoesNotApply
from .ag09_shared_groups import theirs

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

JOURNEYS = [Journey("AG-07b answer files", ["files"], run)]
