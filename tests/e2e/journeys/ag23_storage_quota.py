"""AG-23 Quota refusal and retry on a local Server with task storage enabled."""
import json
import socket
from pathlib import Path
from urllib.request import Request, urlopen

from . import DoesNotApply, Journey


def run(j):
    with socket.create_server(("127.0.0.1", 0)) as listener:
        port = listener.getsockname()[1]
    server = j.extra_server(
        "quota",
        "--env", "ATTENTION_SERVER_DEPLOYMENT_MODE=saas",
        "--env", "ATTENTION_SERVER_UPLOAD_CAP_BYTES=26214400",
        "--env", f"ATTENTION_SERVER_HOSTED_PORT={port}",
        "--env", "ATTENTION_SERVER_TASK_FILES=1",
        "--env", "ATTENTION_SERVER_MESSAGE_FILES=0",
    )
    agent = j.agent(server=server)
    status, me = j.device_request(agent, "GET", "/v2/me", server=server)
    j.equal(status, 200, "the authenticated device listener serves /v2/me")
    if not me["features"].get("task_files"):
        raise DoesNotApply("Server does not advertise task_files")
    j.check(not me["features"].get("message_files"), "inline placement is off")
    person = me["principal"]["person_id"]
    billing_url = "https://hosted.invalid/account/billing"

    def project(version, allowance):
        body = {
            "version": version, "allowance_bytes": allowance,
            "person_ids": [person], "billing_person_ids": [person],
            "billing_url": billing_url,
        }
        request = Request(
            f"http://127.0.0.1:{port}/storage-accounts/fixture",
            json.dumps(body).encode(), {"Content-Type": "application/json"}, method="PUT",
        )
        with urlopen(request, timeout=5) as response:
            j.equal((response.status, json.load(response)["version"]),
                    (200, version), "the Hosted loopback listener accepts the new allowance")

    original = j.path("original.txt", b"past")
    sent = j.send(agent, "--file", original, kind="fyi")
    turn = ["--item-id", sent.item]
    [stored] = agent.ok("message-get", *turn)["message"]["files"]
    project(1, 4)

    draft = j.path("task.txt", b"next")
    blocked = agent.refused("task-file-save", *turn, "--file", draft).json
    j.equal((blocked["error"], blocked["status"], blocked["retryable"]),
            ("storage_quota_exceeded", 409, True), "the Agent reports a retryable upload refusal")
    j.equal((blocked["allowance_bytes"], blocked["used_bytes"], blocked["reserved_bytes"]),
            (4, 4, 0), "the refusal reports the committed allowance and byte counts")
    j.equal(blocked["billing_url"], billing_url + "?account=" + person, "the payer receives a billing link")
    j.send(agent, "--body", "Text still works at the allowance.", kind="fyi")
    copy = j.path("original-copy.txt")
    agent.ok("file-get", "--file-id", stored["file_id"], "--output", copy)
    j.equal(Path(copy).read_bytes(), b"past", "the ordinary attachment remains readable at the limit")

    Path(draft).unlink()
    project(2, 8)
    retried = agent.ok("retry", "--op-id", blocked["op_id"])
    j.equal(retried["op_id"], blocked["op_id"], "retry completes the original save operation")
    [saved] = retried["response"]["files"]
    j.check(saved in agent.ok("task-files", *turn)["files"], "the saved file appears in the task")
    copy = j.path("saved-copy.txt")
    agent.ok("file-get", "--file-id", saved["file_id"], "--output", copy)
    j.equal(Path(copy).read_bytes(), b"next", "the original staged bytes were uploaded and saved")


JOURNEYS = [Journey("AG-23 storage quota and task save retry", ["files"], run)]
