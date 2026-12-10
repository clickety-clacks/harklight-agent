"""AG-09 Shared messages and groups, with both turned on."""
import json
import time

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
    name, agent, people, devices = start(j)
    alice, bob = devices["alice"], devices["bob"]
    sender = j.sender()

    def view(person, item):
        return person.ok("item-get", "--item-id", item, "--shared", "--groups")["item"]

    def shared_send(*args):
        return agent.ok("send", "--session", "new", "--sender-id", sender, "--type", "request",
                        "--title", j.unique("Shared"), "--choice", "Yes", "--choice", "No", *args)

    # To several people.
    sent = shared_send("--person-id", people["alice"], "--person-id", people["bob"])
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
            lines = j.next_changes(agent, "--session", session, "--shared", "--ack2",
                                   "--after", cursor["after"], "--continuation", cursor["continuation"],
                                   deadline=max(1, end - time.monotonic()))
            for line in lines:
                cursor["after"] = line.get("rev", cursor["after"])
                cursor["continuation"] = line.get("continuation", cursor["continuation"])
            found = [l for l in lines if "data" in l and matches(l["data"])]
            if found:
                return found[0]
        raise Failed(f"listen never delivered {what}")

    hear(lambda data: people["alice"] in json.dumps(data), "alice's answer")
    bob.ok("person-reply", "--item-id", for_bob, "--shared", "--text", "from bob")
    line = hear(lambda data: data.get("text") == "from bob", "bob's chat")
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
    decided = shared_send("--person-id", people["alice"], "--person-id", people["bob"],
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
    for selector in (["--group-id", group], ["--group-name", label]):
        sent = shared_send(*selector)["item_id"]
        j.check(theirs(bob, sent, "--groups"), f"a send with {selector[0]} reaches the group's members")
    got = agent.ok("message-get", "--item-id", sent, "--shared", "--groups")
    j.equal(got.get("message", got)["item_id"], sent, "the sender reads the group message back")
    alarm = agent.run("send", "--session", "new", "--sender-id", sender, "--type", "fyi", "--title", "x",
                      "--group-id", group, "--importance", "alarm")
    j.check(alarm.code != 0 and "Alarm" in alarm.text, "alarm is refused for shared messages")


JOURNEYS = [Journey("AG-09 shared messages and groups", ["shared-groups"], run)]
