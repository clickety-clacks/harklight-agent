"""AG-22 Task files through the Agent CLI and MCP."""
import uuid
from pathlib import Path

from . import DoesNotApply, Journey
from .ag10_mcp import Session, b64


def run(j):
    flags = j.path("task-files.json", '{"task_files":true,"message_files":false}')
    name = j.extra_server("task-files", "--feature-flags", flags)
    agent = j.agent(server=name)
    features = agent.ok("capabilities").get("features", {})
    if not features.get("task_files"):
        raise DoesNotApply("Server does not advertise task_files")
    j.check(not features.get("message_files"), "task files are available with inline placement off")

    report = j.path("report.txt", b"synthetic report")
    sent = j.send(agent, "--reply", "--body", "The report is attached.", "--file", report)
    turn = ["--item-id", sent.item]
    entries = agent.ok("message-entries", *turn)["entries"]
    [original] = agent.ok("message-get", *turn)["message"]["files"]
    copy = j.path("report-copy.txt")
    agent.ok("file-get", "--file-id", original["file_id"], "--output", copy)
    j.equal(Path(copy).read_bytes(), b"synthetic report", "ordinary attachments still download")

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


JOURNEYS = [Journey("AG-22 task files", ["files", "mcp"], run)]
