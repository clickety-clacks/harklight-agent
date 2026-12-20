"""AG-22 Inline file manifests and task files through the Agent CLI and MCP."""
import uuid
from pathlib import Path

from . import DoesNotApply, Journey
from .ag04_answer import PNG
from .ag10_mcp import Session, b64


def run(j):
    flags = j.path("message-files.json", '{"message_files":true}')
    name = j.extra_server("message-files", "--feature-flags", flags)
    agent = j.agent(server=name)
    if not agent.ok("capabilities").get("features", {}).get("message_files"):
        raise DoesNotApply("Server does not advertise message_files")

    image = j.path("chart.png", PNG)
    report = j.path("report.txt", b"synthetic report")
    handle = agent.ok("file-upload", "--file", image, "--content-type", "image/png")["response"]["file_id"]
    body = "Chart follows.\n\n![Chart](attachment:1)\n\n[Report](attachment:2)"
    sent = j.send(agent, "--reply", "--body", body, "--file-id", handle, "--file", report)
    turn = ["--item-id", sent.item]
    initial = agent.ok("message-get", *turn)["message"]
    j.equal((initial["message"]["body"], [f["name"] for f in initial["files"]]),
            (body, ["chart.png", "report.txt"]), "send keeps the body and declared file order")

    revised_body = "New order.\n\n[Report](attachment:1)\n\n![Chart](attachment:2)"
    revised = agent.ok("revise", *turn, "--base-revision", "1", "--title", sent.title, "--body", revised_body,
                       *[f"--file-id={f['file_id']}" for f in reversed(initial["files"])])["response"]["message"]
    j.equal((revised["message"]["body"], [f["name"] for f in revised["files"]]),
            (revised_body, ["report.txt", "chart.png"]), "a revision uses its own file order")

    reply_body = "Chat report.\n\n[Report](attachment:1)"
    agent.ok("reply", *turn, "--body", reply_body, "--file", report)
    entries = agent.ok("message-entries", *turn)["entries"]
    reply = next(e for e in entries if e.get("text") == reply_body)
    j.equal([f["name"] for f in reply["files"]], ["report.txt"], "Chat has its own file manifest")

    saved_path = j.path("task.txt", b"saved independently")
    saved = agent.ok("task-file-save", *turn, "--file", saved_path)["response"]["files"][0]
    j.equal(agent.ok("message-entries", *turn)["entries"], entries, "saving adds no Chat entry")
    listed = agent.ok("task-files", *turn)["files"]
    j.check(saved in listed, "the Agent lists the independently saved file")
    copy = j.path("download.txt")
    agent.ok("file-get", "--file-id", saved["file_id"], "--output", copy)
    j.equal(Path(copy).read_bytes(), b"saved independently", "the returned ID downloads through file-get")

    mcp = Session(j, agent, "task-files")
    mcp.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                               "clientInfo": {"name": "e2e", "version": "1"}})
    mcp.send({"jsonrpc": "2.0", "method": "notifications/initialized"})
    j.equal(mcp.ok("task_files_list", item_id=sent.item)["files"], listed, "MCP lists the same files")
    uploaded = mcp.ok("file_upload", name="mcp.txt", content_base64=b64(b"saved by MCP"))
    args = dict(item_id=sent.item, file_ids=uploaded["file_ids"], op_id=str(uuid.uuid4()))
    first = mcp.ok("task_files_save", **args)
    replay = mcp.ok("task_files_save", **args)
    j.equal(replay["files"], first["files"], "a repeated MCP save returns the same file IDs")
    after = mcp.ok("task_files_list", item_id=sent.item)["files"]
    j.equal([f for f in after if f["name"] == "mcp.txt"], first["files"], "replay adds no second file")


JOURNEYS = [Journey("AG-22 inline attachments and task files", ["files", "mcp"], run)]
