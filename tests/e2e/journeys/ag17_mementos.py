"""AG-17 Mementos through the real CLI and stdio MCP, including older Servers."""
import json
import uuid

from . import Journey
from .ag10_mcp import Session


def run(j):
    agent = j.agent()
    sender = j.sender()
    marker = j.unique("topline")
    supported = agent.ok("capabilities").get("features", {}).get("mementos") is True
    if not supported:
        for args in (
            ("send", "--session", "new", "--sender-id", sender, "--title", "Tracked", "--type", "fyi",
             "--memento", marker),
            ("search", "--memento", marker),
        ):
            result = agent.run(*args)
            j.check(result.code != 0 and "does not support mementos" in result.text,
                    "an older Server produces a clear refusal, never an unfiltered search or dropped memento")
        return

    original = [marker, "  Mixed Case ☃  ", marker, ""]
    flags = [flag for value in original for flag in ("--memento", value)]
    sent = j.send(agent, *flags, kind="fyi", sender=sender)

    def read(item=sent.item):
        return agent.ok("message-get", "--item-id", item)["message"]

    j.equal(sent.output["response"]["message"]["message"]["mementos"], original, "send result includes mementos")
    j.equal(read()["message"]["mementos"], original, "read preserves order, duplicates, Unicode, whitespace and empty strings")
    j.equal(next(m for m in agent.ok("messages", "--sender", sender)["messages"]
                 if m["item_id"] == sent.item)["message"]["mementos"], original, "message list carries mementos")
    other = j.agent("other")
    j.equal([m["item_id"] for m in other.ok("search", "--memento", marker)["items"]],
            [sent.item], "another connection can find a message by exact memento")
    for value in (marker.upper(), "Mixed Case ☃", j.unique("missing")):
        j.equal(agent.ok("search", "--memento", value)["items"], [], "search is exact and returns no nonmatches")
    j.equal(agent.ok("search", "--memento", marker, "--sender", j.unique("other-sender"))["items"], [],
            "memento combines with other filters")

    for args, expected in ((["--memento", "replacement"], ["replacement"]), ([], ["replacement"]),
                           (["--clear-mementos"], [])):
        agent.ok("revise", "--item-id", sent.item, "--base-revision", str(read()["revision"]),
                 "--title", sent.title, *args)
        j.equal(read()["message"].get("mementos", []), expected, "revise replaces, keeps or clears mementos")
    j.equal(agent.ok("search", "--memento", marker)["items"], [], "search uses current mementos")
    message_json = j.path("revision.json", json.dumps(read()["message"]))
    agent.ok("revise", "--item-id", sent.item, "--base-revision", str(read()["revision"]),
             "--message-json", message_json, "--memento", "json-revision")
    j.equal(read()["message"]["mementos"], ["json-revision"], "JSON revision also carries mementos")

    progress = agent.ok("send", "--session", "new", "--sender-id", sender, "--type", "progress",
                        "--title", j.unique("Topline"), "--progress", "10", "--progress-stage", "build",
                        "--memento", marker)
    item, session = progress["item_id"], progress["session_handle"]
    for args, expected in (([], [marker]), (["--memento", "next"], ["next"]), (["--clear-mementos"], [])):
        agent.ok("progress", "--session", session, "--request", item, "--percent", "20", "--stage", "build", *args)
        j.equal(read(item)["message"].get("mementos", []), expected, "Progress keeps, replaces or clears mementos")

    # Changing only agent metadata leaves the person's item and activity alone.
    phone = j.device()
    # The shared fixture's legacy device enrollment is an agent connection;
    # its item view intentionally carries agent metadata and account feed rev.
    # Compare every person-visible field, retaining person revision and Seen.
    def visible_item():
        item = j.item(phone, progress["item_id"])
        item.pop("rev", None)
        item["message"].pop("mementos", None)
        return item

    person_before = visible_item()
    agent_revision = read(progress["item_id"])["revision"]
    agent.ok("progress", "--session", session, "--request", progress["item_id"], "--memento", "metadata-only")
    j.equal(visible_item(), person_before, "metadata-only Progress leaves the person item unchanged")
    j.equal(read(progress["item_id"])["revision"], agent_revision + 1, "agent revision advances independently")
    agent.ok("progress", "--session", session, "--request", progress["item_id"], "--memento", "metadata-only")
    j.equal(visible_item(), person_before, "identical mementos stay invisible to the person")

    agent.ok("revise", "--item-id", progress["item_id"],
             "--base-revision", str(read(progress["item_id"])["revision"]), "--clear-mementos")
    j.equal(visible_item(), person_before, "metadata-only revise clear leaves the person item unchanged")
    agent.ok("revise", "--item-id", progress["item_id"],
             "--base-revision", str(read(progress["item_id"])["revision"]), "--clear-mementos")
    j.equal(visible_item(), person_before, "clearing already-empty mementos stays invisible to the person")


    # The two-phase send used by integrations freezes mementos before execution.
    key = str(uuid.uuid4())
    prepared_marker = j.unique("prepared-topline")
    agent.ok("send", "--session", "new", "--sender-id", sender, "--type", "fyi",
             "--title", j.unique("Prepared"), "--memento", prepared_marker,
             "--op-id", key, "--prepare")
    executed = agent.ok("send", "--execute", "--op-id", key)
    prepared_item = executed["item_id"]
    j.equal(read(prepared_item)["message"]["mementos"], [prepared_marker],
            "prepared execution uses frozen mementos without restating them")
    j.equal(agent.ok("retry", "--op-id", key)["response"]["message"]["message"]["mementos"],
            [prepared_marker], "send replay preserves the array")
    clear_key = str(uuid.uuid4())
    agent.ok("revise", "--item-id", prepared_item, "--base-revision", str(read(prepared_item)["revision"]),
             "--title", read(prepared_item)["message"]["title"], "--clear-mementos", "--op-id", clear_key)
    j.equal(agent.ok("retry", "--op-id", clear_key)["response"]["message"]["message"]["mementos"], [],
            "revision replay preserves explicit empty mementos")

    mcp = Session(j, agent, "mementos")
    mcp.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                               "clientInfo": {"name": "e2e", "version": "1"}})
    mcp.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
    made = mcp.ok("send", title=j.unique("MCP tracked"), type="fyi", session="new", mementos=original)["message"]
    item = made["item_id"]
    j.equal(read(item)["message"]["mementos"], original, "MCP send passes mementos unchanged")
    j.equal([m["item_id"] for m in mcp.ok("search", memento=marker)["items"]], [item], "MCP search filters")
    for values in (["MCP replacement"], []):
        mcp.ok("revise", item_id=item, base_revision=read(item)["revision"], mementos=values)
        j.equal(read(item)["message"].get("mementos", []), values, "MCP revise replaces and clears")
    mcp.ok("progress", session=session, request=progress["item_id"], percent=30, stage="verify", mementos=[marker])
    j.equal(read(progress["item_id"])["message"]["mementos"], [marker], "MCP Progress passes mementos")
    mcp.ok("progress", session=session, request=progress["item_id"], percent=40, stage="verify", mementos=[])
    j.equal(read(progress["item_id"])["message"].get("mementos", []), [], "MCP Progress clears mementos")
    person_before = visible_item()
    mcp.ok("progress", session=session, request=progress["item_id"], mementos=["metadata-only-mcp"])
    j.equal(visible_item(), person_before, "MCP metadata-only Progress leaves person item unchanged")



JOURNEYS = [Journey("AG-17 Mementos and older-Server compatibility", ["send", "inbox", "mcp"], run)]
