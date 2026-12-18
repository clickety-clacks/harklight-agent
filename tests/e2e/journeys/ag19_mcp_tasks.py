"""AG-19 `listen` as an MCP task: a client that supports MCP tasks (protocol 2026-07-28)
is told when the person answers or chats, without holding `listen` open."""
import json
import time

from harness import Failed, wait_until

from . import Journey

TASKS = "io.modelcontextprotocol/tasks"
EVENTS = "io.modelcontextprotocol/events"
SUBSCRIPTION = "io.modelcontextprotocol/subscriptionId"
MODERN = "2026-07-28"


class Modern:
    """The real `harklight-agent mcp` server spoken to over stdio, without a handshake."""

    def __init__(self, j, client, tasks=True):
        self.j, self.next_id, self.client = j, 0, client
        self.stream = client.with_env(HARKLIGHT_MCP_TASKS="1").stream("mcp", stdin=True) if tasks \
            else client.stream("mcp", stdin=True)

    def send(self, message):
        self.j.log(f"> {json.dumps(message)[:2000]}")
        self.stream.process.stdin.write(json.dumps(message) + "\n")
        self.stream.process.stdin.flush()

    def request(self, method, params=None, version=MODERN, extensions=None):
        self.next_id += 1
        ident = self.next_id
        meta = {"io.modelcontextprotocol/protocolVersion": version,
                "io.modelcontextprotocol/clientInfo": {"name": "e2e", "version": "1"},
                "io.modelcontextprotocol/clientCapabilities": {"extensions": extensions or {}}}
        self.send({"jsonrpc": "2.0", "id": ident, "method": method, "params": {**(params or {}), "_meta": meta}})
        return self.stream.event(lambda m: m.get("id") == ident, f"the answer to {method}")

    def listen(self, task=True, **arguments):
        return self.request("tools/call", {"name": "listen", "arguments": arguments},
                            extensions={TASKS: {}} if task else None)

    def task(self, task_id):
        return self.request("tasks/get", {"taskId": task_id})

    def close(self):
        self.stream.process.stdin.close()
        return self.stream.wait().code


def run(j):
    agent, phone = j.agent(), j.device()
    sent = j.send(agent, "--choice", "Yes", "--choice", "No")
    scope = {"session": sent.session, "timeout_seconds": 1}

    # Without the flag the server is today's: no discovery, and the 2026-07-28 handshake is pushed back.
    off = Modern(j, agent, tasks=False)
    j.equal(off.request("server/discover")["error"]["code"], -32601, "with tasks off there is no discovery")
    legacy = off.request("initialize", {"protocolVersion": MODERN, "capabilities": {},
                                       "clientInfo": {"name": "e2e", "version": "1"}}, version=None)
    j.equal(legacy["result"]["protocolVersion"], "2025-11-25", "with tasks off a 2026-07-28 client is pushed back")
    j.equal(off.request("events/list")["error"]["code"], -32601, "with tasks off there are no events")
    j.equal(off.close(), 0, "the server exits when its client closes")

    on = Modern(j, agent)
    found = on.request("server/discover")["result"]
    j.check(found["resultType"] == "complete" and MODERN in found["supportedVersions"]
            and "2025-11-25" in found["supportedVersions"], "discovery lists the revisions")
    j.equal(found["capabilities"]["extensions"], {TASKS: {}, EVENTS: {}},
            "discovery advertises the tasks and events extensions")
    j.equal(on.request("tools/list", version="1900-01-01")["error"]["code"], -32022,
            "an unknown revision is an unsupported protocol version error")
    listed = on.request("tools/list")["result"]
    j.check(listed["resultType"] == "complete" and len(listed["tools"]) == 32, "tools/list answers modern requests")
    listen_tool = next(t for t in listed["tools"] if t["name"] == "listen")
    j.check("MCP tasks" in listen_tool["description"], "listen's description says it can run as a task")
    old = Modern(j, agent)
    j.equal(old.request("initialize", {"protocolVersion": MODERN, "capabilities": {},
                                      "clientInfo": {"name": "e2e", "version": "1"}}, version=None)
            ["result"]["protocolVersion"], "2025-11-25", "a 2026-07-28 handshake is still pushed back to 2025-11-25")
    old.close()

    # A client without the extension gets a plain listen.
    plain = on.listen(task=False, **scope)["result"]
    j.equal((plain["resultType"], plain["structuredContent"]["timed_out"]), ("complete", True),
            "listen without the extension answers as today")

    # With it, a task at once: working while nothing has arrived, even past timeout_seconds.
    started = on.listen(**scope)["result"]
    j.equal((started["resultType"], started["status"]), ("task", "working"), "listen answers with a working task")
    j.check(started["pollIntervalMs"] <= 30000 and started["ttlMs"] >= 7 * 24 * 3600 * 1000,
            "the task has a poll interval up to 30 seconds and the tracking window as its time to live")
    time.sleep(3)
    j.equal(on.task(started["taskId"])["result"]["status"], "working",
            "the task keeps waiting after timeout_seconds lapses")

    # The person chats; the task completes with what listen would have returned.
    phone.ok("person-reply", "--item-id", sent.item, "--text", "hello task")
    done = wait_until(lambda: (lambda r: r if r["status"] == "completed" else None)(on.task(started["taskId"])["result"]),
                      "the task to complete")
    j.equal(done["resultType"], "complete", "tasks/get is a complete result")
    chat = done["result"]
    j.check("hello task" in json.dumps(chat) and chat["structuredContent"]["timed_out"] is False
            and not chat.get("isError"), "the completed task carries the person's chat")
    j.equal(on.task(started["taskId"])["result"]["result"], chat, "and keeps carrying it")

    # What the task delivered is not delivered again.
    again = on.listen(task=False, **scope)["result"]
    j.check("hello task" not in json.dumps(again) and again["structuredContent"]["timed_out"] is True,
            "a plain listen afterwards does not hear it again")

    # The same activity as an event on a push stream.
    listed = on.request("events/list")["result"]
    [event] = listed["events"]
    j.equal((event["name"], event["delivery"]), ("harklight.activity", ["push"]), "events/list offers the activity event")
    j.check("session" in event["inputSchema"]["properties"] and "timeout_seconds" not in event["inputSchema"]["properties"],
            "its arguments are listen's, without timeout_seconds")
    stream_id = on.next_id + 1
    on.send({"jsonrpc": "2.0", "id": stream_id, "method": "events/stream", "params": {
        "name": "harklight.activity", "arguments": {"session": sent.session}, "cursor": None,
        "_meta": {"io.modelcontextprotocol/protocolVersion": MODERN}}})
    on.next_id = stream_id
    active = on.stream.event(lambda m: m.get("method") == "notifications/events/active", "the stream's confirmation")
    j.equal((active["params"]["cursor"], active["params"]["_meta"][SUBSCRIPTION]), (None, stream_id),
            "the stream is confirmed and tagged with its request id")
    phone.ok("person-reply", "--item-id", sent.item, "--text", "hello event")
    pushed = on.stream.event(lambda m: m.get("method") == "notifications/events/event", "the pushed event")["params"]
    j.check("hello event" in json.dumps(pushed["data"]) and pushed["name"] == "harklight.activity"
            and pushed["_meta"][SUBSCRIPTION] == stream_id and "timed_out" not in pushed["data"],
            "the person's Chat arrives as an event carrying what listen returns")
    on.send({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": stream_id}})
    time.sleep(1)
    after = on.listen(task=False, **scope)["result"]
    j.check("hello event" not in json.dumps(after) and after["structuredContent"]["timed_out"] is True,
            "a cancelled stream stops listening, and what it delivered is not delivered again")

    # A task id stays answerable on a new connection, while working and once completed.
    second = on.listen(**scope)["result"]["taskId"]
    j.equal(on.close(), 0, "the server exits when its client closes with a task working")
    resumed = Modern(j, agent)
    j.equal(resumed.task(second)["result"]["status"], "working", "a working task answers on a new connection")
    phone.ok("person-reply", "--item-id", sent.item, "--text", "after reconnect")
    finished = wait_until(lambda: (lambda r: r if r["status"] == "completed" else None)(resumed.task(second)["result"]),
                          "the resumed task to complete")
    j.check("after reconnect" in json.dumps(finished) and "hello task" not in json.dumps(finished),
            "the resumed task completes with the next chat only")
    j.equal(resumed.close(), 0, "the server exits when its client closes")
    later = Modern(j, agent)
    j.equal(later.task(second)["result"]["result"], finished["result"], "a completed task answers on a new connection")
    j.equal(later.task("00000000-0000-4000-8000-000000000000").get("error", {}).get("code"), -32602,
            "an unknown task is an invalid parameters error")

    # Errors listen would return fail the task; cancelling stops it.
    failed = later.listen(session="no-such-session")["result"]["taskId"]
    broken = wait_until(lambda: (lambda r: r if r["status"] != "working" else None)(later.task(failed)["result"]),
                        "the task for a bad session to end")
    j.check(broken["status"] == "failed" and broken["error"]["message"], "an error listen would return fails the task")
    waiting = later.listen(**scope)["result"]["taskId"]
    j.equal(later.request("tasks/cancel", {"taskId": waiting})["result"]["resultType"], "complete",
            "tasks/cancel is acknowledged")
    j.equal(later.task(waiting)["result"]["status"], "cancelled", "the cancelled task is cancelled")
    j.equal(later.close(), 0, "the server exits when its client closes")


JOURNEYS = [Journey("AG-19 listen as an MCP task", ["mcp"], run)]
