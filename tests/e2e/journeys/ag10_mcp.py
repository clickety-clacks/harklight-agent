"""AG-10 One MCP session that calls all tools."""
import base64
import hashlib
import json
import uuid

from harness import Failed

from . import Journey
from .ag04_answer import PNG, SCREEN
from .ag09_shared_groups import make_group, start


class Session:
    """The real `harklight-agent mcp` server spoken to over stdio."""

    def __init__(self, j, client, name):
        self.j, self.name, self.calls, self.next_id = j, name, set(), 0
        self.stream = client.stream("mcp", stdin=True)

    def send(self, message):
        self.j.log(f"> {json.dumps(message)[:2000]}")
        self.stream.process.stdin.write(json.dumps(message) + "\n")
        self.stream.process.stdin.flush()

    def request(self, method, params=None):
        self.next_id += 1
        ident = self.next_id
        self.send({"jsonrpc": "2.0", "id": ident, "method": method, "params": params or {}})
        return self.stream.event(lambda m: m.get("id") == ident, f"the answer to {method}")

    def tool(self, tool_name, **arguments):
        """Call a tool and return (result, structured value or None)."""
        answer = self.request("tools/call", {"name": tool_name, "arguments": arguments})
        if "error" in answer:
            raise Failed(f"{tool_name}: protocol error {answer['error']}")
        result = answer["result"]
        self.calls.add(tool_name)
        value = result.get("structuredContent")
        if value is None:
            text = next((c["text"] for c in result["content"] if c["type"] == "text"), None)
            try:
                value = json.loads(text) if text else None
            except ValueError:
                value = text
        return result, value

    def ok(self, tool_name, **arguments):
        result, value = self.tool(tool_name, **arguments)
        self.j.check(not result.get("isError"), f"MCP {tool_name} succeeds"
                     + (f": {json.dumps(result)[:600]}" if result.get("isError") else ""))
        return value

    def error(self, tool_name, **arguments):
        result, _ = self.tool(tool_name, **arguments)
        self.j.check(result.get("isError"), f"MCP {tool_name} reports a refusal as a tool error")
        return json.dumps(result)


def b64(data):
    return base64.b64encode(data).decode()


def theirs(session, sent_item):
    for item in session.ok("inbox", shared=True, groups=True, limit=100)["items"]:
        if item["message"]["message_id"] == sent_item:
            return item["item_id"]
    raise Failed(f"{sent_item} is not in the inbox")


def run(j):
    name, agent, people, devices = start(j, "mcp")
    group = make_group(j, name, people, devices, j.unique("MCP team"))

    mcp = Session(j, agent, "agent")
    hello = mcp.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                       "clientInfo": {"name": "e2e", "version": "1"}})["result"]
    j.equal((hello["protocolVersion"], hello["serverInfo"]["name"] != ""), ("2025-06-18", True),
            "initialize negotiates the version")
    mcp.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
    tools = [t["name"] for t in mcp.request("tools/list")["result"]["tools"]]
    j.equal(len(tools), 34, "tools/list offers 34 tools")
    j.check("session_end" not in tools, "tools/list omits the legacy session end command")
    j.equal(mcp.request("no/such")["error"]["code"], -32601, "an unknown method is a JSON-RPC error")

    # The person using the same tools, as their own connection.
    phone = Session(j, devices["owner"], "phone")
    phone.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                 "clientInfo": {"name": "e2e", "version": "1"}})

    capabilities = mcp.ok("capabilities")
    j.check(capabilities["shared_messages"], "capabilities")
    mcp.ok("groups")

    mcp.error("send", title="mixed", type="request", choices=["Yes", {"id": "no", "label": "No"}])

    def send(**arguments):
        return mcp.ok("send", **arguments)["message"]

    # Send, with every field mapped, and the default sender.
    sent = send(title="-" + j.unique("MCP ask"), type="request", choices=["Yes", "--no"],
                  body="-starts with a hyphen", importance="high", by_when="2031-01-02T03:04:05Z", stake="s", ask="Choose a release date",
                  thread="t", display_name="MCP", session="new", default={"choice": "Yes", "at": "2031-01-02T03:04:05Z"},
                  choice_styles={"Yes": "primary"},
                  files=[{"name": "a.txt", "content_type": "text/plain", "content_base64": b64(b"inline")}])
    item, session = sent["item_id"], sent["session"]
    j.check(item and session, "send returns the item and session")
    mine = phone.ok("item_get", item_id=item)["item"]
    message = mine["message"]
    j.check(message["title"].startswith("-"), "a title that starts with a hyphen stays a title")
    j.equal((message["body"], message["stake"], message["thread"], message["urgency"], message["ask"]),
            ("-starts with a hyphen", "s", "t", "high", "Choose a release date"), "every field reaches the person")
    j.equal([a["label"] for a in message["answer_ui"]["actions"]][:2], ["Yes", "--no"], "choices keep their text")
    connection = message["sender_id"]
    j.check(connection.startswith("e2e agent-"), "the sender defaults to the connection's name")
    missing = mcp.request("tools/call", {"name": "send", "arguments": {}})
    j.check("error" in missing or missing["result"].get("isError"), "a missing required field is refused")

    # Reads.
    got = mcp.ok("message_get", item_id=item)
    j.equal(got.get("message", got)["item_id"], item, "message_get")
    j.check(item in json.dumps(mcp.ok("messages", session=session)), "messages")
    j.check(item in json.dumps(mcp.ok("search", q=message["title"])), "search")
    j.check(item in json.dumps(phone.ok("inbox", limit=100)), "inbox")
    by_name = phone.ok("item_get", message_id=message["message_id"], sender=connection)["item"]
    j.equal(by_name["item_id"], item, "item_get finds a message by its sender and message ID")
    for text in ("first", "second"):
        phone.ok("person_reply", item_id=item, text=text)
    newest = phone.ok("item_get", message_id=message["message_id"], sender=connection, entries=True, limit=1)
    [last] = newest["entries"]["entries"]
    older = phone.ok("item_get", item_id=item, entries=True, before=last["entry_id"], limit=1)["entries"]["entries"]
    j.equal((last["text"], [e["text"] for e in older]), ("second", ["first"]), "and pages back through its entries")

    began = mcp.ok("read", session=session)
    j.equal(sorted(began), ["baseline", "changes", "rev"], "a first read returns a baseline, changes and a position")
    phone.ok("person_reply", item_id=item, text="third")
    later = mcp.ok("read", session=session, after=began["rev"])
    j.equal(sorted(later), ["changes", "rev"], "reading after a position returns no baseline")
    j.check("third" in json.dumps(later["changes"]) and "first" not in json.dumps(later["changes"])
            and later["rev"] > began["rev"], "only what changed since, and the new position")

    # Files.
    upload = mcp.ok("file_upload", name="b.bin", content_base64=b64(b"uploaded"))
    j.equal(sorted(upload), ["file_ids", "op_id"], "file_upload returns the IDs and the operation")
    [file_id] = upload["file_ids"]
    got, _ = mcp.tool("file_get", file_id=mine["files"][0]["file_id"])
    resource = next(c for c in got["content"] if c["type"] in ("resource", "image"))
    blob = resource.get("data") or resource["resource"].get("blob") or b64(resource["resource"]["text"].encode())
    j.equal(base64.b64decode(blob), b"inline", "file_get returns the file's bytes")
    spare = [mcp.ok("file_upload", name=n, content_base64=b64(b"spare"))["file_ids"][0] for n in ("c.bin", "d.bin")]
    key = str(uuid.uuid4())
    j.equal(mcp.ok("discard_uploads", file_ids=spare, op_id=key), {"discarded": spare, "op_id": key},
            "discard_uploads discards each file and says which")
    kept = mcp.ok("file_upload", name="e.bin", content_base64=b64(b"spare"))["file_ids"][0]
    key = str(uuid.uuid4())
    result, value = mcp.tool("discard_uploads", file_ids=[kept, "no-such-upload"], op_id=key)
    j.equal((result.get("isError"), value.get("error"), value.get("discarded"), value.get("op_id")),
            (True, "not_found", [kept], key), "a failed discard says what was already discarded")
    # What it reports discarded is gone: an unused upload attaches, a discarded one does not.
    # (Without a session the Server refuses any attachment, so the sends name one.)
    live = mcp.ok("file_upload", name="f.bin", content_base64=b64(b"live"))["file_ids"][0]
    send(title=j.unique("Live"), type="fyi", session="new", file_ids=[live])
    for gone in spare + [kept]:
        mcp.error("send", title=j.unique("Gone"), type="fyi", session="new", file_ids=[gone])

    pictured = send(title=j.unique("Picture"), type="request", reply=True, session="new",
                    files=[{"name": "p.png", "content_type": "image/png", "content_base64": b64(PNG)}])["item_id"]
    [picture] = phone.ok("item_get", item_id=pictured)["item"]["files"]
    got, value = mcp.tool("file_get", file_id=picture["file_id"])
    j.equal(value, {"kind": "file", "file_id": picture["file_id"], "content_type": "image/png",
                    "size": len(PNG), "sha256": picture["sha256"]}, "file_get describes the file")
    image = next(c for c in got["content"] if c["type"] == "image")
    j.equal((image["mimeType"], base64.b64decode(image["data"])), ("image/png", PNG), "a picture comes as an image")

    # The inbox, a page at a time.
    first = phone.ok("inbox", limit=1)
    second = phone.ok("inbox", limit=1, page=first["next_page"])
    j.check(len(first["items"]) == 1 and len(second["items"]) == 1
            and first["items"][0]["item_id"] != second["items"][0]["item_id"], "inbox pages through")

    # The person chats with a file; the agent listens, acknowledges and replies.
    phone.ok("person_reply", item_id=item, text="why?", file_ids=[])
    file_chat = devices["owner"].ok("person-reply", "--item-id", item, "--text", "look",
                                    "--file", j.path("p.txt", "person"))
    heard = mcp.ok("listen", session=session, ack2=True, timeout_seconds=30)
    j.check("why?" in json.dumps(heard) and heard["timed_out"] is False, "listen returns the chat")
    entry = file_chat["response"]["entry"]
    mcp.ok("receipt", item_id=item, entry_id=entry["entry_id"])
    mcp.ok("file_use", item_id=item, entry_id=entry["entry_id"], file_id=entry["files"][0]["file_id"],
           transfer="transferred", use="used")
    mcp.ok("reply", item_id=item, body="because", file_ids=[file_id], in_reply_to=entry["entry_id"])
    entries = mcp.ok("message_entries", item_id=item)
    j.check("because" in json.dumps(entries), "message_entries")
    [attached] = next(e for e in entries["entries"] if e.get("text") == "because")["files"]
    j.equal((attached["name"], attached["sha256"]), ("b.bin", hashlib.sha256(b"uploaded").hexdigest()),
            "an uploaded file keeps its name and bytes")
    quiet = mcp.ok("listen", session=send(title=j.unique("Quiet"), type="fyi", session="new")["session"],
                   timeout_seconds=1)
    j.equal(quiet["timed_out"], True, "listen stops at its timeout when nothing arrives")

    # Focus, Show and advisories.
    status, _ = j.device_request(devices["owner"], "PUT", "/v2/devices/me/focus",
                                 {"screen": "message", "item_id": item, "ttl_s": 120}, server=name)
    viewing = next(c for c in mcp.ok("focus")["clients"] if c.get("item_id") == item)
    mcp.ok("show", item_id=item, device_id=viewing["device_id"], chat=True)
    status, report = j.device_request(devices["owner"], "PUT", "/v2/devices/me/focus",
                                      {"screen": "inbox", "ttl_s": 120}, server=name)
    j.equal(status, 200, "the selected device reports focus again")
    j.equal(((report.get("show") or {}).get("item_id"), (report.get("show") or {}).get("target")),
            (item, "chat"), "MCP show with chat and a device opens the Chat on that device")
    mcp.error("advisory_ack", item_id=item, advisory_id="none")

    # Revise, progress, the person's answer, result.
    mcp.ok("revise", item_id=item, base_revision=1, body="second")
    j.equal(phone.ok("item_get", item_id=item)["item"]["message"]["title"], message["title"],
            "revise without a title keeps the current one")
    mcp.error("revise", item_id=item, base_revision=1, title="stale")
    whole = send(title=j.unique("Whole"), type="fyi", session="new")["item_id"]
    mcp.ok("revise", item_id=whole, base_revision=1, message={"title": "Replaced whole", "body": "all of it", "created_at": 1})
    replaced = phone.ok("item_get", item_id=whole)["item"]["message"]
    j.equal((replaced["title"], replaced.get("body")), ("Replaced whole", "all of it"), "revise takes a whole message")
    old = mcp.ok("message_get", item_id=whole, revision=1)
    j.check("Whole " in json.dumps(old) and "Replaced whole" not in json.dumps(old), "message_get reads an old revision")

    # The identical call with the same op_id is a retry, also with inline files.
    filed = {"title": j.unique("Filed"), "type": "fyi", "session": "new", "op_id": str(uuid.uuid4()),
             "files": [{"name": "note.txt", "content_base64": b64(b"hello")}]}
    one, two = send(**filed), send(**filed)
    j.equal((two["item_id"], two["session"]), (one["item_id"], one["session"]),
            "repeating a send with files returns the same message")

    custom = send(title=j.unique("Screen"), type="request", session="new", answer_ui=json.loads(json.dumps(SCREEN)),
                  files=[{"name": "cover.png", "content_base64": b64(PNG)}])
    selections = [{"input_id": "cover-choice", "action_id": "blue"}]
    phone.ok("answer", item_id=custom["item_id"], request_revision=1, result=None, selections=selections)
    answered = phone.ok("item_get", item_id=custom["item_id"])["item"]
    terminal = answered["terminal"]
    j.equal((terminal["state"], terminal.get("answer"), terminal.get("selections")),
            ("answered", {"kind": "result", "value": None}, selections), "a null result and its selections are the answer")
    phone.ok("answer", item_id=item, request_revision=2, choice="choice-1", comment="note")
    mcp.ok("result", item_id=item, status="applied")

    progress = send(title=j.unique("Job"), type="progress", session="new", progress={"percent": 10, "stage": "go"})
    mcp.ok("progress", session=progress["session"], request=progress["item_id"], percent=60, stage="go", note="n")
    phone.ok("dismiss", item_id=progress["item_id"], request_revision=2)

    fyi = send(title=j.unique("FYI"), type="fyi")
    phone.ok("seen", item_id=fyi["item_id"])
    other = send(title=j.unique("FYI"), type="fyi")
    phone.ok("bulk_seen", items=[{"item_id": other["item_id"], "request_revision": 1}])

    form = send(title=j.unique("Retract"), reply=True, type="request")
    mcp.ok("retract", item_id=form["item_id"])
    mcp.error("retract", item_id=form["item_id"])
    cleared = send(title=j.unique("Clear"), reply=True, type="request", session="new")
    mcp.ok("lifecycle", item_id=cleared["item_id"], action="cleared")

    # An operation key repeats its result, and refuses other arguments.
    key = str(uuid.uuid4())
    title = j.unique("Keyed")
    one = send(title=title, type="fyi", op_id=key)
    two = send(title=title, type="fyi", op_id=key)
    j.equal(two["item_id"], one["item_id"], "the same op_id returns the same message")
    result, value = mcp.tool("send", title=title + " other", type="fyi", op_id=key)
    j.equal((result.get("isError"), value.get("error"), value.get("op_id")), (True, "operation_conflict", key),
            "a used op_id with other arguments is a conflict")

    # Shared chat close.
    shared = send(title=j.unique("Shared"), type="request", reply=True, session="new",
                    person_ids=[people["owner"], people["bob"]])
    j.check(theirs(phone, shared["item_id"]), "a shared send reaches the person")
    mine = theirs(phone, shared["item_id"])
    phone.ok("person_reply", item_id=mine, text="shared waiting", shared=True)
    began = mcp.ok("read", session=shared["session"], shared=True)
    j.check("shared waiting" in json.dumps(began["baseline"]) and began.get("continuation"),
            "a first shared read starts from what is pending, with a continuation")
    phone.ok("person_reply", item_id=mine, text="shared later", shared=True)
    later = mcp.ok("read", session=shared["session"], shared=True, after=began["rev"],
                   continuation=began["continuation"])
    j.check("shared later" in json.dumps(later["changes"]), "and the continuation reads on")
    mcp.ok("chat_close", item_id=shared["item_id"])

    if capabilities.get("features", {}).get("feedback"):
        mcp.ok("send_feedback", feedback="The tool list is clear", intent="Report on Harklight")
    else:
        mcp.error("send_feedback", feedback="The tool list is clear")

    for tool, args in [
        ("task_files_list", {}),
        ("task_files_save", {"file_ids": ["upload-from-disabled-server"]}),
    ]:
        result, refusal = mcp.tool(tool, item_id=item, **args)
        j.equal((result.get("isError"), refusal["error"]), (True, "unsupported"),
                f"{tool} reports that the feature is off")

    unused = sorted(set(tools) - mcp.calls - phone.calls)
    j.equal(unused, [], "every tool was called")
    mcp.stream.process.stdin.close()
    j.equal(mcp.stream.wait().code, 0, "the MCP server exits when its client closes")


JOURNEYS = [Journey("AG-10 one MCP session that calls every tool", ["mcp"], run)]
