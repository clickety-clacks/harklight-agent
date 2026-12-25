"""AG-02c A send without a thread is given a new one, returned with a reminder to reuse it."""
import http.client
import json
import ssl
import urllib.parse
import uuid

from harness import Failed

from . import Journey, DoesNotApply
from .ag01c_web_sign_in import post, web_origin
from .ag09_shared_groups import start as shared_server
from .ag10_mcp import Session


def reminder(thread, flag="--thread"):
    return f"auto-assigned; pass {flag} {thread} on follow-ups about this topic"


def person_thread(item):
    """The thread a person's client would use: the item's, or its message's."""
    return item.get("thread") or (item.get("message") or {}).get("thread")


class Browser:
    """The person signed in on the Web: a person's client, not an agent connection.

    The fixture enrolls every device through the Agent, which makes it an
    agent connection, and agents always see a message's thread."""

    def __init__(self, j):
        self.server = j.server()
        self.origin = web_origin(self.server)
        link_file = j.path(f"browser-sign-in-{j.unique('link')}")
        j.fixture("owner", "browser-sign-in", "--output", link_file)
        with open(link_file) as f:
            link = f.read().strip()
        status, cookie = post(self.server, f"{self.origin}/sign-in",
                              {"origin": self.origin, "content-type": "text/plain"},
                              urllib.parse.urlsplit(link).fragment)
        if status != 204 or not cookie:
            raise Failed(f"browser sign-in returned {status}")
        self.cookie = cookie.split(";")[0]
        self.j = j

    def get(self, path):
        parts = urllib.parse.urlsplit(self.origin)
        context = ssl.create_default_context(cafile=self.server["ca_file"])
        connection = http.client.HTTPSConnection(parts.hostname, parts.port, context=context, timeout=30)
        try:
            connection.request("GET", path, headers={"origin": self.origin, "cookie": self.cookie,
                                                     "accept": "application/json"})
            response = connection.getresponse()
            body = response.read()
        finally:
            connection.close()
        self.j.log(f"$ [browser] GET {path}\n  {response.status} {body[:2000].decode(errors='replace')}")
        if response.status != 200:
            raise Failed(f"the person's browser read of {path} returned {response.status}")
        return json.loads(body)

    def item(self, item_id):
        return self.get(f"/v2/items/{item_id}")["item"]


def is_uuid4(value):
    try:
        return isinstance(value, str) and str(uuid.UUID(value)) == value and uuid.UUID(value).version == 4
    except ValueError:
        return False


def run(j):
    agent = j.agent()
    sender = j.sender()

    first = j.send(agent, "--reply", sender=sender)
    auto = first.message.get("thread")
    if auto is None:
        j.equal(("thread" in first.output, "thread_reminder" in first.output), (False, False),
                "with no thread from the Server, the Agent reports none")
        raise DoesNotApply(f"Server {j.server()['version']} predates assigned threads")

    # The send output carries the thread and one reminder line.
    j.check(is_uuid4(auto), "a send without --thread is given a new UUID thread")
    j.equal((first.output.get("thread"), first.output.get("thread_reminder")), (auto, reminder(auto)),
            "the send output shows the thread and reminds the agent to pass it on follow-ups")
    person = Browser(j)
    j.equal(person_thread(person.item(first.item)), None,
            "the person's client sees no thread while the message is alone in it")

    empty = j.send(agent, "--reply", "--thread", "", sender=sender)
    j.check(is_uuid4(empty.output.get("thread")) and empty.output["thread"] != auto
            and empty.output.get("thread_reminder") == reminder(empty.output["thread"]),
            "an empty --thread is given its own new thread, with the reminder")

    # A follow-up that passes the thread keeps it and gets no reminder. The
    # first message now shares it, so the person's clients receive its thread
    # as an ordinary item change.
    before = person.get("/v2/changes")
    follow = j.send(agent, "--reply", "--thread", auto, sender=sender)
    j.equal((follow.message.get("thread"), "thread" in follow.output, "thread_reminder" in follow.output),
            (auto, False, False), "a passed thread is kept, with no reminder")
    feed = person.get(f"/v2/changes?after={before['rev']}")
    changed = {c["data"]["item_id"]: c["data"] for c in feed.get("changes", [])
               if c["kind"] == "item" and c["data"].get("item_id") in (first.item, follow.item)}
    j.equal({item: person_thread(data) for item, data in changed.items()}, {first.item: auto, follow.item: auto},
            "after the second message joins, the person's feed carries the thread on both messages")
    j.equal((person_thread(person.item(first.item)), person_thread(person.item(follow.item))), (auto, auto),
            "and both items show the thread to the person")

    # The thread stays together in the person's inbox order: the unrelated
    # message sent between the first and the follow-up does not sit between them.
    inbox = {i["item_id"]: i["rank"] for i in person.get("/v2/inbox?limit=100")["items"]}
    ranks = [inbox[item] for item in (first.item, empty.item, follow.item)]
    j.check(len({(r.get("section"), r.get("group"), r.get("level")) for r in ranks}) == 1,
            f"the three messages rank in one section, group and priority: {ranks}")
    order = sorted((first.item, empty.item, follow.item), key=lambda item: inbox[item]["key"])
    j.check(abs(order.index(first.item) - order.index(follow.item)) == 1,
            "in the person's inbox order the thread's two messages are next to each other, the unrelated one outside them")

    # Reads show it, so an agent can find it again.
    got = agent.ok("message-get", "--item-id", first.item)["message"]
    j.equal(got.get("thread"), auto, "message-get shows the assigned thread")
    listed = {m["item_id"]: m.get("thread") for m in agent.ok("messages", "--sender", sender)["messages"]}
    j.equal(listed, {first.item: auto, empty.item: empty.output["thread"], follow.item: auto},
            "messages shows each message's thread")
    j.equal(person_thread(person.item(empty.item)), None, "a lone assigned thread stays hidden from the person")
    found = {m["item_id"]: m.get("thread") for m in agent.ok("search", "--sender", sender)["items"]}
    j.equal(found, listed, "search shows each message's thread")
    by_thread = agent.ok("search", "--q", first.title)["items"]
    j.equal([m.get("thread") for m in by_thread], [auto], "search by text shows the thread")

    # A revise without --thread keeps it.
    revised = agent.ok("revise", "--item-id", first.item, "--base-revision", "1", "--title", first.title + " revised")
    j.equal((revised["response"]["message"].get("thread"), "thread_reminder" in revised,
             person_thread(person.item(first.item))),
            (auto, False, auto), "a revise keeps the assigned thread")
    lone = j.send(agent, "--reply", sender=sender)
    agent.ok("revise", "--item-id", lone.item, "--base-revision", "1", "--title", lone.title + " revised")
    j.equal((agent.ok("message-get", "--item-id", lone.item)["message"].get("thread"),
             person_thread(person.item(lone.item))),
            (lone.output["thread"], None), "a revised lone message keeps its thread, still hidden from the person")

    # A revision that moves a message into a lone assigned thread joins it: the
    # earlier message reaches the person with the thread as an item change.
    alone = j.send(agent, "--reply", sender=sender)
    mover = j.send(agent, "--reply", sender=sender)
    joined = alone.output["thread"]
    before = person.get("/v2/changes")
    whole = j.path(f"{j.unique('join')}.json", json.dumps({
        "title": mover.title + " joined", "message_type": "request", "created_at": 1796000000000,
        "thread": joined,
        "answer_ui": {"schema": "attention-client.actions/1",
                      "actions": [{"id": "reply", "kind": "text", "label": "Reply"}]}}))
    agent.ok("revise", "--item-id", mover.item, "--base-revision", "1", "--message-json", whole)
    feed = person.get(f"/v2/changes?after={before['rev']}")
    changed = {c["data"]["item_id"]: person_thread(c["data"]) for c in feed.get("changes", [])
               if c["kind"] == "item" and c["data"].get("item_id") in (alone.item, mover.item)}
    j.equal(changed, {alone.item: joined, mover.item: joined},
            "after a revision joins the thread, the person's feed carries it on both messages")
    j.equal((person_thread(person.item(alone.item)), person_thread(person.item(mover.item))), (joined, joined),
            "and both items show the thread to the person")

    # A superseding send without --thread stays in the earlier message's thread.
    second = j.send(agent, "--reply", "--supersedes", follow.item, sender=sender)
    j.equal(second.message.get("thread"), auto, "a superseding send keeps the superseded message's thread")

    # A retried send returns the thread first assigned.
    op = str(uuid.uuid4())
    title = j.unique("Retried")
    done = agent.ok("send", "--session", "new", "--sender-id", sender, "--type", "fyi", "--title", title, "--op-id", op)
    again = agent.ok("retry", "--op-id", op)
    j.check(is_uuid4(done.get("thread")) and again.get("thread") == done["thread"]
            and again.get("thread_reminder") == reminder(done["thread"]),
            "a retry returns the same assigned thread and reminder")

    # MCP: the result carries the thread and a reminder in the tool's own terms.
    mcp = Session(j, agent, "auto-thread")
    mcp.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                               "clientInfo": {"name": "e2e", "version": "1"}})
    mcp.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
    sent = mcp.ok("send", title=j.unique("MCP"), type="fyi", sender=sender, session="new")
    thread = sent.get("thread")
    j.check(is_uuid4(thread) and sent["message"].get("thread") == thread,
            "MCP send without thread returns the assigned thread")
    j.equal(sent.get("thread_reminder"), reminder(thread, "thread"), "MCP send reminds the agent to pass it")
    kept = mcp.ok("send", title=j.unique("MCP"), type="fyi", sender=sender, session="new", thread=thread)
    j.equal((kept["message"].get("thread"), "thread_reminder" in kept), (thread, False),
            "MCP send with a thread keeps it, with no reminder")
    item = sent["message"]["item_id"]
    j.equal(mcp.ok("message_get", item_id=item)["message"].get("thread"), thread, "MCP message_get shows the thread")
    j.equal({m["item_id"]: m.get("thread") for m in mcp.ok("messages", sender=sender)["messages"]}.get(item),
            thread, "MCP messages shows the thread")
    j.equal({m["item_id"]: m.get("thread") for m in mcp.ok("search", sender=sender)["items"]}.get(item),
            thread, "MCP search shows the thread")


def shared(j):
    name, agent, people, devices = shared_server(j, "auto-thread")
    sender = j.sender()
    sent = agent.ok("send", "--session", "new", "--sender-id", sender, "--type", "request", "--title",
                    j.unique("Shared"), "--choice", "Yes", "--person-id", people["alice"],
                    "--person-id", people["bob"])
    thread = sent["response"]["message"].get("thread")
    if thread is None:
        raise DoesNotApply(f"Server {j.server(name)['version']} predates assigned threads")
    j.check(is_uuid4(thread) and sent.get("thread") == thread and sent.get("thread_reminder") == reminder(thread),
            "a shared send without --thread is given a new thread, with the reminder")
    def seen_by(person):
        items = devices[person].ok("inbox", "--shared", "--limit", "100")["items"]
        return person_thread(next(i for i in items if i["message"]["message_id"] == sent["item_id"]))

    j.equal((seen_by("alice"), seen_by("bob")), (None, None),
            "people see no thread while the shared message is alone in it")
    j.equal(agent.ok("message-get", "--item-id", sent["item_id"], "--shared")["message"].get("thread"), thread,
            "the sending agent reads the shared message's thread")
    kept = agent.ok("send", "--session", "new", "--sender-id", sender, "--type", "request", "--title",
                    j.unique("Shared"), "--choice", "Yes", "--person-id", people["alice"],
                    "--person-id", people["bob"], "--thread", thread)
    j.equal((kept["response"]["message"].get("thread"), "thread_reminder" in kept), (thread, False),
            "a shared send with a thread keeps it")
    j.equal((seen_by("alice"), seen_by("bob")), (thread, thread),
            "once a second shared message joins, people see the first message's thread")


JOURNEYS = [Journey("AG-02c a send without a thread is given one", ["send", "mcp"], run),
            Journey("AG-02d a shared send without a thread is given one", ["send"], shared)]
