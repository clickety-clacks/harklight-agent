"""UP-01 (the Agent's half) What an agent and a person did before a Server upgrade is still there.

The release run's upgrade leg starts the stack on the older Server and sets
HARKLIGHT_E2E_UPGRADE_SERVER_PACKAGE to the candidate. Other runs upgrade
HARKLIGHT_E2E_PREVIOUS_SERVER_PACKAGE to HARKLIGHT_E2E_SERVER_PACKAGE. Either
way the journey upgrades a Server of its own, so no other journey is disturbed.
"""
import hashlib
import json
import os

from . import Journey, NotRun


def packages(j):
    """(older, newer). None for the older one means the stack's own Server is it."""
    newer = os.environ.get("HARKLIGHT_E2E_UPGRADE_SERVER_PACKAGE")
    if newer:
        return None, newer
    older = os.environ.get("HARKLIGHT_E2E_PREVIOUS_SERVER_PACKAGE")
    newer = os.environ.get("HARKLIGHT_E2E_SERVER_PACKAGE")
    if not (older and newer):
        raise NotRun("set HARKLIGHT_E2E_UPGRADE_SERVER_PACKAGE, or the previous and current Server packages")
    return older, newer


def run(j):
    older, newer = packages(j)
    name = j.extra_server("upgrade", package=older)
    agent, phone = j.agent(server=name), j.device(server=name)
    before_version = j.server(name)["version"]

    def line_for(item, text=None):
        if text:
            return lambda l: l["data"]["item_id"] == item and l["data"].get("text") == text
        return lambda l: l["data"]["item_id"] == item and l["data"]["terminal"]["state"] == "answered"

    def answer(sent, *args):
        phone.ok("answer", "--item-id", sent.item, "--request-revision", "1", *args)
        j.listen_until(agent, line_for(sent.item), "the answer", "--session", sent.session, "--ack2")

    # An answered request, a conversation, an acknowledged FYI, an open request with a file.
    answered = j.send(agent, "--choice", "Ship", "--choice", "Hold", "--body", "the full question")
    answer(answered, "--choice", "choice-1", "--comment", "after lunch")
    agent.ok("result", "--item-id", answered.item, "--status", "applied")
    chatted = j.send(agent, "--reply")
    phone.ok("person-reply", "--item-id", chatted.item, "--text", "why?")
    j.listen_until(agent, line_for(chatted.item, "why?"), "the chat", "--session", chatted.session, "--ack2")
    agent.ok("reply", "--item-id", chatted.item, "--body", "because")
    fyi = j.send(agent, kind="fyi")
    phone.ok("seen", "--item-id", fyi.item)
    note = j.path("note.txt", b"kept across the upgrade")
    waiting = j.send(agent, "--reply", "--file", note)

    sent = {"answered": answered, "chatted": chatted, "fyi": fyi, "waiting": waiting}

    def view():
        """What the agent and the person read back, less what a newer Server may add."""
        got = {}
        for label, message in sent.items():
            mine = agent.ok("message-get", "--item-id", message.item)["message"]
            theirs = j.item(phone, message.item)
            entries = agent.ok("message-entries", "--item-id", message.item)["entries"]
            end = mine.get("terminal") or {}
            got[label] = {
                "title": mine["message"]["title"],
                "body": mine["message"].get("body"),
                "choices": [(a.get("id"), a.get("label")) for a in
                            (mine["message"].get("answer_ui") or {}).get("actions", [])],
                "agent_sees": (mine["acknowledged"], end.get("state"), end.get("answer"), end.get("outcome"),
                               (mine.get("result") or {}).get("status")),
                "state": (theirs.get("terminal") or {}).get("state"),
                "acknowledged": theirs["acknowledged"],
                "answer": (theirs.get("terminal") or {}).get("answer"),
                "result": (theirs.get("result") or {}).get("status"),
                "files": [(f["name"], f["sha256"]) for f in theirs["files"]],
                "entries": [(e["kind"], e.get("author"), e.get("text")) for e in entries],
            }
        return got

    before = view()
    j.check(before["answered"]["answer"] and before["answered"]["result"] == "applied"
            and before["fyi"]["acknowledged"] and before["waiting"]["files"]
            and {"why?", "because"} <= {text for _, _, text in before["chatted"]["entries"]},
            f"the older Server holds an answer, a result, Acknowledged, Chat and a file: {json.dumps(before)}")

    was = (before_version, j.server(name)["source_commit"])
    j.fixture("upgrade", "--server-package", newer, server=name)
    after_version = j.server(name)["version"]
    j.check((after_version, j.server(name)["source_commit"]) != was,
            f"the Server was upgraded from {before_version} to {after_version}")

    after = view()
    for label in sent:
        j.equal(after[label], before[label], f"the {label} message is as it was")
    found = agent.ok("messages", "--session", waiting.session)
    j.check(waiting.item in json.dumps(found), "the agent still lists its message by session")
    [attached] = j.item(phone, waiting.item)["files"]
    saved = j.path("saved.txt")
    phone.ok("file-get", f"--file-id={attached['file_id']}", "--output", saved)
    with open(saved, "rb") as f:
        j.equal(hashlib.sha256(f.read()).hexdigest(), hashlib.sha256(b"kept across the upgrade").hexdigest(),
                "the attached file still downloads")

    # What was open can still be answered, Chat goes on, and new messages work.
    answer(waiting, "--comment", "done after the upgrade")
    j.equal(j.item(phone, waiting.item)["terminal"]["state"], "answered", "a request from before the upgrade can be answered")
    phone.ok("person-reply", "--item-id", chatted.item, "--text", "still there?")
    j.listen_until(agent, line_for(chatted.item, "still there?"), "Chat after the upgrade",
                   "--session", chatted.session, "--ack2")
    j.equal(agent.ok("reply", "--item-id", chatted.item, "--body", "yes")["kind"], "committed", "Chat goes on")
    fresh = j.send(agent, "--choice", "Yes", "--choice", "No")
    j.check(fresh.item in [i["item_id"] for i in phone.ok("inbox", "--limit", "100")["items"]],
            "a new message reaches the person")
    answer(fresh, "--choice", "choice-1")
    j.equal(j.item(phone, fresh.item)["terminal"]["state"], "answered", "and is answered")


JOURNEYS = [Journey("UP-01 messages, answers and Chat survive a Server upgrade", ["upgrade"], run)]
