"""AG-09 Shared messages and groups, with both turned on."""
import json
import os
import time
from uuid import uuid4

from harness import DEADLINE, Failed

from . import Journey, NotRun, DoesNotApply

GROUPS = {"harklight-features": "shared_messages,groups"}


def start(j, label="shared"):
    """A Server with shared messaging and groups, a sender and two other people."""
    name = j.extra_server(label, "--env", "ATTENTION_SERVER_SHARED_MESSAGES=1", "--env", "ATTENTION_SERVER_GROUPS=1",
                          people="owner,alice,bob")
    agent = j.agent(server=name)
    capabilities = agent.ok("capabilities")
    if not (capabilities["shared_messages"] and capabilities["groups"]):
        raise DoesNotApply(f"Server {j.server(name)['version']} does not offer shared messages and groups")
    people = {p: j.server(name)["people"][p]["person_id"] for p in ("owner", "alice", "bob")}
    devices = {p: j.device(p, server=name, person=p) for p in ("owner", "alice", "bob")}
    return name, agent, people, devices


def make_group(j, name, people, devices, label):
    """Alice creates a group and Bob joins it, as the app would."""
    status, made = j.device_request(devices["alice"], "POST", "/v2/groups", {"name": label}, GROUPS, server=name)
    j.equal(status, 200, "a person creates a group")
    group = made["group"]["id"]
    status, invited = j.device_request(devices["alice"], "POST", f"/v2/groups/{group}/invitations",
                                       {"person_id": people["bob"]}, GROUPS, server=name)
    j.equal(status, 200, "and invites another person")
    status, _ = j.device_request(devices["bob"], "POST", f"/v2/group-invitations/{invited['invitation']['id']}/accept",
                                 {}, GROUPS, server=name)
    j.equal(status, 200, "who accepts")
    return group


def theirs(person, sent_item, *scope):
    """Each recipient has their own item ID; its message ID is the sender's item."""
    for item in person.ok("inbox", "--shared", *scope, "--limit", "100")["items"]:
        if item["message"]["message_id"] == sent_item:
            return item["item_id"]
    return None


def run(j):
    if os.environ.get("HARKLIGHT_E2E_HOSTED_STACK"):
        return hosted(j)
    name, agent, people, devices = start(j)
    alice, bob = devices["alice"], devices["bob"]
    sender = j.sender()

    def view(person, item):
        return person.ok("item-get", "--item-id", item, "--shared", "--groups")["item"]

    def shared_send(*args):
        return agent.ok("send", "--session", "new", "--sender-id", sender, "--type", "request",
                        "--title", j.unique("Shared"), "--choice", "Yes", "--choice", "No", *args)

    # A calling system owns keys; the Agent owns their connection-scoped mapping.
    book = {"users": {"reviewer": people["alice"], "writer": people["bob"]}, "groups": {}}
    j.equal(agent.ok("team", "project", "--set-json", json.dumps(book)), book,
            "the caller stores its named address book")
    j.equal(agent.ok("team", "project"), book, "the caller reads its map")
    agent.ok("team", "other", "--set-json", '{"users":{},"groups":{}}')
    j.equal(agent.ok("team", "project"), book, "another map does not replace it")
    missing = agent.refused("send", "--session", "new", "--sender-id", sender,
                           "--type", "fyi", "--title", j.unique("Missing"),
                           "--team", "project", "--to", "user:absent", "--to", "group:absent")
    j.check("user:absent" in missing.text and "group:absent" in missing.text,
            "missing caller keys are reported together")

    # A prepared operation retains its resolved audience when the caller edits the map.
    op = str(uuid4())
    prepared = shared_send("--team", "project", "--to", "user:reviewer",
                           "--prepare", "--op-id", op)
    j.check(prepared["kind"] != "committed", "mapped send can be prepared offline")
    edited = {"users": {"reviewer": people["bob"]}, "groups": {}}
    agent.ok("team", "project", "--set-json", json.dumps(edited))
    committed = agent.ok("send", "--execute", "--op-id", op)
    retried = agent.ok("retry", "--op-id", op)
    j.equal(retried["item_id"], committed["item_id"], "retry after a map edit keeps the original item")
    j.check(theirs(alice, committed["item_id"]) and not theirs(bob, committed["item_id"]),
            "the resolved audience stays pinned to the prepared operation")
    agent.ok("team", "project", "--set-json", json.dumps(book))

    # To several people.
    sent = shared_send("--team", "project", "--to", "user:reviewer", "--to", "user:writer")
    item, session = sent["item_id"], sent["session_handle"]
    for_alice, for_bob = theirs(alice, item), theirs(bob, item)
    j.check(for_alice and for_bob, "each person named receives the shared request")
    place = agent.ok("read", "--session", session, "--shared", "--pending", "--prepare")
    alice.ok("answer", "--item-id", for_alice, "--shared", "--request-revision", "1", "--choice", "choice-1")
    got = agent.ok("message-get", "--item-id", item, "--shared")
    j.check(people["alice"] in json.dumps(got), "the sender sees who answered")
    resumed = agent.lines("read", "--session", session, "--shared", "--pending", "--resume", place["token"])
    j.equal(resumed[-1]["kind"], "baseline_complete", "the pending baseline resumes")
    cursor = {"after": place["rev"], "continuation": place["continuation"]}

    def hear(matches, what):
        """Shared activity is followed with the caller's position and continuation."""
        end = time.monotonic() + DEADLINE
        while time.monotonic() < end:
            lines = agent.lines("read", "--session", session, "--shared", "--ack2",
                                   "--team", "project", "--after", cursor["after"], "--continuation", cursor["continuation"],
                                   deadline=max(1, end - time.monotonic()))
            for line in lines:
                cursor["after"] = line.get("rev", cursor["after"])
                cursor["continuation"] = line.get("continuation", cursor["continuation"])
            found = [l for l in lines if "data" in l and matches(l["data"])]
            if found:
                return found[0]
        raise Failed(f"listen never delivered {what}")

    answered = hear(lambda data: people["alice"] in json.dumps(data), "alice's answer")
    j.equal(answered["data"].get("caller_user"), "reviewer", "answers carry the caller's user key")
    bob.ok("person-reply", "--item-id", for_bob, "--shared", "--text", "from bob")
    line = hear(lambda data: data.get("text") == "from bob", "bob's chat")
    j.equal(line["data"].get("caller_user"), "writer", "Chat carries the caller key after an answer")
    j.check(people["bob"] in json.dumps(line), "the sender hears each person's chat with who wrote it")
    agent.ok("receipt", "--item-id", item, "--shared", "--entry-id", line["data"]["entry_id"])
    agent.ok("reply", "--item-id", item, "--shared", "--body", "to bob only",
             "--notify-person-id", people["bob"])
    for person, own in ((alice, for_alice), (bob, for_bob)):
        entries = person.ok("item-get", "--item-id", own, "--shared", "--entries")["entries"]["entries"]
        j.check("to bob only" in [e.get("text") for e in entries], f"{person.name} sees the targeted reply")
    closed = agent.ok("chat-close", "--item-id", item)
    j.equal(closed["kind"], "committed", "the sender closes chat on a shared message")
    late = bob.refused("person-reply", "--item-id", for_bob, "--shared", "--text", "too late")
    j.check(late.json["error"], "no chat is accepted after it")

    # One decider.
    decided = shared_send("--team", "project", "--to", "user:reviewer", "--to", "user:writer",
                          "--decider-id", people["bob"])["item_id"]
    hers = theirs(alice, decided)
    j.check(hers, "the person who is not the decider still receives the request")
    refused = alice.refused("answer", "--item-id", hers, "--shared", "--request-revision", "1",
                            "--choice", "choice-1")
    j.check(refused.json["error"], "only the decider may settle the request")
    bob.ok("answer", "--item-id", theirs(bob, decided), "--shared", "--request-revision", "1",
           "--choice", "choice-2")
    got = agent.ok("message-get", "--item-id", decided, "--shared")
    j.check("answered" in json.dumps(got), "the decider's answer settles it")

    # A shared FYI is acknowledged against the revision the person saw.
    note = agent.ok("send", "--session", "new", "--sender-id", sender, "--type", "fyi", "--title", j.unique("Note"),
                    "--person-id", people["alice"], "--person-id", people["bob"])["item_id"]
    own = theirs(alice, note)
    agent.ok("revise", "--item-id", note, "--shared", "--base-revision", "1", "--title", j.unique("Note again"))
    marked = alice.ok("acknowledge", "--item-id", own, "--shared", "--request-revision", "2")
    j.equal(marked["kind"], "committed", "a person acknowledges a shared FYI")
    j.equal(view(alice, own)["acknowledged"], True, "and sees it as Acknowledged")

    # To a group, by ID and by name.
    label = j.unique("Release team")
    group = make_group(j, name, people, devices, label)
    status, invited = j.device_request(alice, "POST", f"/v2/groups/{group}/invitations",
                                       {"person_id": people["owner"]}, GROUPS, server=name)
    j.device_request(devices["owner"], "POST", f"/v2/group-invitations/{invited['invitation']['id']}/accept",
                     {}, GROUPS, server=name)
    listed = agent.ok("groups")
    j.check(group in json.dumps(listed) and label in json.dumps(listed), "groups lists what the person joined")
    book["groups"]["reviewers"] = group
    agent.ok("team", "project", "--set-json", json.dumps(book))
    for selector in (["--group-id", group], ["--group-name", label],
                     ["--team", "project", "--to", "group:reviewers"]):
        sent = shared_send(*selector)["item_id"]
        j.check(theirs(bob, sent, "--groups"), f"a send with {selector[0]} reaches the group's members")
    got = agent.ok("message-get", "--item-id", sent, "--shared", "--groups")
    j.equal(got.get("message", got)["item_id"], sent, "the sender reads the group message back")
    alarm = agent.run("send", "--session", "new", "--sender-id", sender, "--type", "fyi", "--title", "x",
                      "--group-id", group, "--importance", "alarm")
    j.check(alarm.code != 0 and "Alarm" in alarm.text, "alarm is refused for shared messages")


JOURNEYS = [Journey("AG-09 shared messages and groups", ["shared-groups"], run)]


def hosted(j):
    """The same caller map on a fresh Hosted organization, locally and remotely."""
    from .ag16_reply_service import expose, free_port
    agent, _ = j.hosted("teams", org=True)
    person = agent  # The enrolled synthetic person uses the same Hosted connection.
    capabilities = agent.ok("capabilities")
    j.check(capabilities["person_id"], "Hosted discovers a stable person ID")
    book = {"users": {"operator": capabilities["person_id"]}, "groups": {}}
    agent.ok("team", "project", "--set-json", json.dumps(book))
    port = free_port()
    with expose(j, agent, port):
        remote = j.client(name="hosted-satellite", env={
            "HARKLIGHT_REMOTE": f"http://127.0.0.1:{port}"})
        for client in (agent, remote):
            audience, scope = "user:operator", "--shared"
            j.equal(client.ok("team", "project"), book, "Hosted map readback across both surfaces")
            sent = j.send(client, "--team", "project", "--to", audience,
                          "--choice", "Yes", "--choice", "No")
            own = theirs(person, sent.item, *(["--groups"] if scope == "--groups" else []))
            j.check(own, "the mapped Hosted recipient sees the request")
            person.ok("answer", "--item-id", own, scope, "--request-revision", "1",
                      "--choice", "choice-1")
            person.ok("person-reply", "--item-id", own, scope, "--text", "Hosted Chat after answer")
            flags = ("--session", sent.session, scope, "--team", "project", "--pending")
            prepared = client.ok("read", *flags, "--prepare")
            lines = client.lines("read", *flags, "--resume", prepared["token"])
            data = [line["data"] for line in lines if line.get("data", {}).get("caller_user") == "operator"]
            j.check(any(d.get("text") == "Hosted Chat after answer" for d in data),
                    "Hosted Chat after answer carries the caller user through either surface")
            j.check(any("terminal" in d for d in data), "Hosted answer carries the caller user")
            chat = next(d for d in data if d.get("text") == "Hosted Chat after answer")
            answer = next(d["terminal"] for d in data if d.get("terminal", {}).get("answer_id"))
            for identifier, value in (("--entry-id", chat["entry_id"]), ("--answer-id", answer["answer_id"])):
                receipt = client.ok("receipt", "--item-id", sent.item, scope, identifier, value)
                j.equal(receipt["kind"], "committed", "Hosted observed Chat and answer receipts commit")
            got = client.ok("message-get", "--item-id", sent.item, scope)
            j.check(sent.item in json.dumps(got), "Hosted mapped send can be looked up")
