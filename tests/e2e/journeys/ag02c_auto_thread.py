"""AG-02c A send without a thread is given a new one, returned with a reminder to reuse it."""
import json
import uuid

from . import Journey, DoesNotApply
from .ag09_shared_groups import start as shared_server
from .ag10_mcp import Session


def reminder(thread, flag="--thread"):
    return f"auto-assigned; pass {flag} {thread} on follow-ups about this topic"


def is_uuid4(value):
    try:
        return isinstance(value, str) and str(uuid.UUID(value)) == value and uuid.UUID(value).version == 4
    except ValueError:
        return False


def run(j):
    agent, phone = j.agent(), j.device()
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
    j.equal(j.item(phone, first.item)["message"].get("thread"), auto, "the person's item carries the thread")

    empty = j.send(agent, "--reply", "--thread", "", sender=sender)
    j.check(is_uuid4(empty.output.get("thread")) and empty.output["thread"] != auto
            and empty.output.get("thread_reminder") == reminder(empty.output["thread"]),
            "an empty --thread is given its own new thread, with the reminder")

    # A follow-up that passes the thread keeps it and gets no reminder.
    follow = j.send(agent, "--reply", "--thread", auto, sender=sender)
    j.equal((follow.message.get("thread"), "thread" in follow.output, "thread_reminder" in follow.output),
            (auto, False, False), "a passed thread is kept, with no reminder")

    # Reads show it, so an agent can find it again.
    got = agent.ok("message-get", "--item-id", first.item)["message"]
    j.equal(got.get("thread"), auto, "message-get shows the assigned thread")
    listed = {m["item_id"]: m.get("thread") for m in agent.ok("messages", "--sender", sender)["messages"]}
    j.equal(listed, {first.item: auto, empty.item: empty.output["thread"], follow.item: auto},
            "messages shows each message's thread")
    found = {m["item_id"]: m.get("thread") for m in agent.ok("search", "--sender", sender)["items"]}
    j.equal(found, listed, "search shows each message's thread")
    by_thread = agent.ok("search", "--q", first.title)["items"]
    j.equal([m.get("thread") for m in by_thread], [auto], "search by text shows the thread")

    # A revise without --thread keeps it.
    revised = agent.ok("revise", "--item-id", first.item, "--base-revision", "1", "--title", first.title + " revised")
    j.equal((revised["response"]["message"].get("thread"), "thread_reminder" in revised,
             j.item(phone, first.item)["message"].get("thread")),
            (auto, False, auto), "a revise keeps the assigned thread")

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
    baseline = mcp.ok("read", session=sent["session"])
    j.check(thread in json.dumps(baseline), "MCP read shows the thread")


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
    for person in ("alice", "bob"):
        items = devices[person].ok("inbox", "--shared", "--limit", "100")["items"]
        mine = next(i for i in items if i["message"]["message_id"] == sent["item_id"])
        j.equal(mine.get("thread"), thread, f"{person} sees the shared message's thread")
    kept = agent.ok("send", "--session", "new", "--sender-id", sender, "--type", "request", "--title",
                    j.unique("Shared"), "--choice", "Yes", "--person-id", people["alice"], "--thread", thread)
    j.equal((kept["response"]["message"].get("thread"), "thread_reminder" in kept), (thread, False),
            "a shared send with a thread keeps it")


JOURNEYS = [Journey("AG-02c a send without a thread is given one", ["send", "mcp"], run),
            Journey("AG-02d a shared send without a thread is given one", ["send"], shared)]
