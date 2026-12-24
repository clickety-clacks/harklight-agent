"""IN-01 Install from the release packages: bootstrap, default start, Agent archive, installer upgrade.

These do not use the stack's Servers. They start from release archives the way
an operator does, inside the journey's own scratch folder, so they need:

  HARKLIGHT_E2E_SERVER_PACKAGE           the Server release archive under test
  HARKLIGHT_E2E_PREVIOUS_SERVER_PACKAGE  the release before it, for the upgrade
  HARKLIGHT_E2E_AGENT_PACKAGE            the Agent release archive under test

Not covered: the installer's rollback to the previous release (it runs when a
store conversion, the compatibility check or the launcher install fails, which
real release packages do not do on demand) and the store check refusing a store.

The installer drives `systemctl --user`. It gets a stand-in for that service
manager, which runs the installed launcher as an ordinary child process, so no
real service on the host is ever touched.

IN-01d is the real-service mode. It installs the Agent's reply service under the
machine's real systemd user manager, with lingering, so it changes the user's
services and lingering setting. It runs only on a disposable Linux machine where
HARKLIGHT_E2E_REAL_SERVICE=1 is set, from a login session (not from a user
service, since it restarts the user manager).
"""
import hashlib
import json
import os
import pwd
import re
import shutil
import signal
import socket
import subprocess
import sys
import tarfile

from harness import Client, json_lines, wait_until

from . import Journey, NotRun

SYSTEMCTL = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "service_manager.py")


def archive(variable):
    path = os.environ.get(variable)
    if not path:
        raise NotRun(f"set {variable} to a release archive")
    return os.path.abspath(path)


def unpack(path, into):
    """Extract a release archive and drop its single top-level folder."""
    staging = into + ".staging"
    with tarfile.open(path) as tar:
        tar.extractall(staging, filter="tar")
    (top,) = os.listdir(staging)
    os.rename(f"{staging}/{top}", into)
    os.rmdir(staging)
    return into


def build_info(package):
    with open(f"{package}/BUILD_INFO") as f:
        return dict(line.rstrip("\n").split("=", 1) for line in f if "=" in line)


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def listening(port):
    with socket.socket() as s:
        s.settimeout(1)
        return s.connect_ex(("127.0.0.1", port)) == 0


def clean_env(home, **extra):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("ATTENTION_SERVER_", "HARKLIGHT_"))}
    env.update(HOME=home, **extra)
    return env


def command(j, argv, env, stdin=None):
    j.log(f"$ {' '.join(map(str, argv))}")
    done = subprocess.run([str(a) for a in argv], env=env, capture_output=True, text=True, timeout=300,
                          input=stdin, stdin=None if stdin is not None else subprocess.DEVNULL)
    j.log(f"  exit {done.returncode}\n  {done.stdout[-3000:]}{done.stderr[-3000:]}")
    return done


class Install:
    """One operator's installation: a home folder, a state folder and free ports."""

    def __init__(self, j, label):
        self.j = j
        self.home = j.path(f"{label}-home")
        self.root = f"{self.home}/.local/share/harklight-server"
        self.state = f"{self.root}/state"
        self.ports = {name: free_port() for name in ("device", "enroll", "owner")}

    def bootstrap(self, package):
        done = command(self.j, [f"{package}/bin/harklight-bootstrap", self.state, "localhost"], clean_env(self.home))
        self.j.equal(done.returncode, 0, "bootstrap from the package succeeds")
        # The operator's own edits to server.env: ports that are free here.
        with open(f"{self.state}/server.env", "a") as f:
            f.write(f"export ATTENTION_SERVER_PORT={self.ports['device']}\n"
                    f"export ATTENTION_SERVER_ENROLL_PORT={self.ports['enroll']}\n"
                    f"export ATTENTION_SERVER_OWNER_PORT={self.ports['owner']}\n"
                    "export RELEASE_DISTRIBUTION=none\n")

    def ready(self):
        wait_until(lambda: all(listening(p) for p in self.ports.values()), "the Server's three listeners", 120)

    def endpoint(self, which):
        return ["--connect", "127.0.0.1", "--name", "localhost", "--port", str(self.ports[which])]

    def enroll(self, package, agent, label, senders="app:e2e/"):
        """Enrol the way SELF_HOST describes: start, owner approval, status.

        With `senders` it is an agent's identity; without, the person's device.
        """
        j = self.j
        client = Client(j, agent, {
            "HARKLIGHT_IDENTITY_DIR": j.path(f"{label}-identity"),
            "HARKLIGHT_CA_FILE": f"{self.state}/tls/ca.pem",
            "HARKLIGHT_DEVICE_PORT": str(self.ports["device"]),
            "HARKLIGHT_AGENT_STATE_DIR": j.path(f"{label}-state"),
        }, label)
        started = client.run("enroll", "start", *self.endpoint("enroll"), "--label", j.unique("Installed"))
        code = re.search(r"\b[A-Z2-7]{10}\b", started.text)
        j.check(started.code == 0 and code, "enroll start against the installed Server prints a code")
        with open(f"{self.state}/person-id") as f:
            person = f.read().strip()
        approved = command(j, [
            f"{package}/bin/harklight", "owner", "approve", *self.endpoint("owner"),
            "--ca", f"{self.state}/tls/ca.pem", "--cert", f"{self.state}/owner/identity.pem",
            "--key", f"{self.state}/owner/identity.key", "--person", person,
            "--code", code.group(0), *(["--senders", senders] if senders else [])],
            clean_env(self.home), stdin="APPROVE\n")
        j.equal(approved.returncode, 0, "the owner created by bootstrap approves it")
        status = client.run("enroll", "status", *self.endpoint("enroll"))
        j.check("approved" in status.text, "enroll status says approved")
        return client

    def pair(self, package, agent, label):
        return (self.enroll(package, agent, f"{label}-agent"),
                self.enroll(package, agent, f"{label}-phone", senders=None))


def title(j, phone, sent):
    return j.item(phone, sent.item)["message"]["title"]


def start_foreground(j, install, package):
    log = open(f"{j.evidence}/server-{os.path.basename(install.home)}.log", "a")
    return subprocess.Popen(
        ["bash", "-c", f'. "{install.state}/server.env"; exec "{package}/bin/attention_server" start'],
        env=clean_env(install.home), stdout=log, stderr=log, stdin=subprocess.DEVNULL, start_new_session=True)


def stop_process(process):
    if process.poll() is None:
        os.killpg(process.pid, signal.SIGINT)
        os.killpg(process.pid, signal.SIGTERM)
        try:
            process.wait(60)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()


def from_package(j):
    server_archive = archive("HARKLIGHT_E2E_SERVER_PACKAGE")
    agent_archive = archive("HARKLIGHT_E2E_AGENT_PACKAGE")
    package = unpack(server_archive, j.path("package"))
    agent_dir = unpack(agent_archive, j.path("agent-package"))
    agent = f"{agent_dir}/harklight-agent"
    j.check(os.access(agent, os.X_OK), "the Agent archive holds an executable harklight-agent")
    j.check(os.path.getsize(f"{agent_dir}/LICENSE") and os.path.getsize(f"{agent_dir}/README.md"),
            "the Agent archive carries its license and readme")

    install = Install(j, "fresh")
    install.bootstrap(package)
    j.equal(os.stat(install.state).st_mode & 0o777, 0o700, "the state folder is private")
    for secret in ("tls/ca.key", "tls/server.key", "owner/identity.key", "server.env"):
        j.equal(os.stat(f"{install.state}/{secret}").st_mode & 0o077, 0, f"{secret} is private")
    with open(f"{install.state}/person-id") as f:
        person = f.read()
    again = command(j, [f"{package}/bin/harklight-bootstrap", install.state, "localhost"], clean_env(install.home))
    j.check(again.returncode != 0, "bootstrap refuses an existing state folder")
    with open(f"{install.state}/person-id") as f:
        j.equal(f.read(), person, "the refused bootstrap leaves the person as it was")

    checked = command(j, ["python3", f"{package}/bin/harklight-check-store", f"{install.state}/relay.sqlite3",
                         f"{package}/BUILD_INFO"], clean_env(install.home))
    j.equal(checked.returncode, 0, "the package's store check accepts the store its bootstrap wrote")

    server = start_foreground(j, install, package)
    try:
        install.ready()
        client, phone = install.pair(package, agent, "installed")
        sent = j.send(client, "--choice", "Yes")
        j.equal(title(j, phone, sent), sent.title, "a message sent with the installed Agent reaches the person")
        stop_process(server)
        j.check(not listening(install.ports["device"]), "stopping the process closes the listeners")
        server = start_foreground(j, install, package)
        install.ready()
        j.equal(title(j, phone, sent), sent.title, "state persists across a restart")
    finally:
        stop_process(server)


class Managed:
    """The installer's layout: releases/, a `current` link, a launcher and a service."""

    def __init__(self, j, label, previous_archive):
        self.j = j
        self.install = Install(j, label)
        root = self.install.root
        self.previous = unpack(previous_archive, j.path(f"{label}-previous"))
        self.previous_tag = "v" + build_info(self.previous)["version"]
        os.makedirs(f"{root}/releases")
        os.makedirs(f"{root}/bin")
        self.install.bootstrap(self.previous)
        shutil.copytree(self.previous, f"{root}/releases/{self.previous_tag}", symlinks=True)
        os.symlink(f"releases/{self.previous_tag}", f"{root}/current")
        with open(f"{root}/bin/start-server", "w") as f:
            f.write(f'#!/usr/bin/env bash\n. "{self.install.state}/server.env"\n'
                    f'exec "{root}/current/bin/attention_server" start\n')
        os.chmod(f"{root}/bin/start-server", 0o755)
        tools = j.path(f"{label}-tools")
        os.makedirs(tools)
        shutil.copy(SYSTEMCTL, f"{tools}/systemctl")
        os.chmod(f"{tools}/systemctl", 0o755)
        self.service = j.path(f"{label}-service")
        os.makedirs(self.service)
        self.env = clean_env(self.install.home, PATH=f"{tools}:{os.environ['PATH']}",
                             E2E_SERVICE_DIR=self.service,
                             E2E_SERVICE_LAUNCHER=f"{root}/bin/start-server")

    def systemctl(self, *args):
        return command(self.j, ["systemctl", "--user", *args, "harklight-server.service"], self.env).stdout.strip()

    def pid(self):
        return int(self.systemctl("show", "--property=MainPID", "--value"))

    def running_release(self):
        pid = self.pid()
        if not pid:
            return None
        return os.path.realpath(f"/proc/{pid}/exe").split("/releases/")[-1].split("/")[0]

    def selected(self):
        return os.readlink(f"{self.install.root}/current")

    def run_installer(self, release_archive, label, damage=False, fail_start=False):
        """Run one release's installer the way its download instructions describe."""
        j = self.j
        package = unpack(release_archive, j.path(f"{label}-selected"))
        info = build_info(package)
        with open(release_archive, "rb") as f:
            actual = hashlib.sha256(f.read()).hexdigest()
        name = f"harklight-server-{info['version']}-linux-x86_64.tar.gz"
        named = j.path(f"{label}-assets-{name}")
        shutil.copy(release_archive, named)
        if damage:  # the bytes on disk no longer match the published digest
            with open(named, "ab") as f:
                f.write(b"\0")
        sums = j.path(f"{label}-SHA256SUMS", f"{actual}  {name}\n")
        env = dict(self.env, HARKLIGHT_RELEASE_TAG=f"v{info['version']}",
                   HARKLIGHT_SOURCE_COMMIT=info["source_commit"],
                   HARKLIGHT_ARCHIVE_SHA256=actual, HARKLIGHT_ARCHIVE_PATH=named,
                   HARKLIGHT_CHECKSUMS_PATH=sums, HARKLIGHT_GUIDE_PATH=f"{package}/SELF_HOST.md")
        if fail_start:
            env["E2E_SERVICE_FAIL_START"] = f"{self.install.state}/fail-start-once"
            with open(env["E2E_SERVICE_FAIL_START"], "w"):
                pass
        done = command(j, [f"{package}/bin/harklight-release-install"], env)
        return done.returncode, done.stdout + done.stderr, f"v{info['version']}"

    def backups(self):
        folder = f"{self.install.root}/backups"
        if not os.path.isdir(folder):
            return []
        return [n for n in os.listdir(folder) if os.path.exists(f"{folder}/{n}/private-root.tar")]

    def stop(self):
        self.systemctl("stop")


def start_previous(j, managed):
    managed.systemctl("start")
    managed.install.ready()
    client, phone = managed.install.pair(managed.previous, j.suite.agent, os.path.basename(managed.install.home))
    sent = j.send(client, "--choice", "Yes")
    return client, phone, sent


def upgrade(j):
    server_archive = archive("HARKLIGHT_E2E_SERVER_PACKAGE")
    previous_archive = archive("HARKLIGHT_E2E_PREVIOUS_SERVER_PACKAGE")
    j.stands_in.append("systemd")
    managed = Managed(j, "upgrade", previous_archive)
    install = managed.install
    try:
        client, phone, sent = start_previous(j, managed)
        before = managed.pid()
        j.equal(managed.running_release(), managed.previous_tag, "the previous release is serving before the upgrade")

        code, output, tag = managed.run_installer(server_archive, "damaged", damage=True)
        j.check(code != 0 and "archive checksum differs" in output, "the installer refuses an archive that differs from its digest")
        j.check(managed.pid() == before and managed.selected() == f"releases/{managed.previous_tag}"
                and not managed.backups(), "the refusal changes nothing and leaves the service running")

        code, output, tag = managed.run_installer(server_archive, "upgrade")
        j.check(code == 0 and "is running under the selected package" in output, "the upgrade reports success")
        install.ready()
        j.equal(managed.selected(), f"releases/{tag}", "the new release is selected")
        j.equal(managed.running_release(), tag, "the running process is the new release's")
        j.equal(len(managed.backups()), 1, "one full backup of the private state is retained")
        j.equal(title(j, phone, sent), sent.title, "the message sent before the upgrade is still there")
        after = j.send(client, kind="fyi")
        j.equal(title(j, phone, after), after.title, "the upgraded Server accepts new messages")

        pid = managed.pid()
        code, output, _ = managed.run_installer(server_archive, "again")
        j.check(code == 0 and "already running; no restart performed" in output and managed.pid() == pid,
                "installing the same release again does not restart it")

        code, output, _ = managed.run_installer(previous_archive, "older")
        j.check(code != 0 and "older than the current package" in output and managed.pid() == pid,
                "the installer refuses to go back to an older release")

        managed.stop()
        code, output, _ = managed.run_installer(server_archive, "recover")
        j.check(code == 0 and "was restarted under the selected package" in output,
                "installing the current release over a stopped service restarts it")
        install.ready()
        j.equal(title(j, phone, after), after.title, "the restart keeps the latest state")
    finally:
        managed.stop()


def failed_start(j):
    server_archive = archive("HARKLIGHT_E2E_SERVER_PACKAGE")
    previous_archive = archive("HARKLIGHT_E2E_PREVIOUS_SERVER_PACKAGE")
    j.stands_in.append("systemd")
    managed = Managed(j, "failing", previous_archive)
    install = managed.install
    try:
        client, phone, sent = start_previous(j, managed)
        code, output, tag = managed.run_installer(server_archive, "fails", fail_start=True)
        j.check(code != 0 and "candidate start failed" in output and "repair forward" in output,
                "a release that fails to start is reported, with what to do next")
        j.check(managed.pid() == 0 and managed.selected() == f"releases/{tag}",
                "the candidate stays selected and stopped")
        j.equal(len(managed.backups()), 1, "the pre-install backup is retained")
        backup = managed.backups()
        code, output, _ = managed.run_installer(server_archive, "retry")
        j.equal(code, 0, "running the installer again brings the release up")
        install.ready()
        j.equal(managed.running_release(), tag, "the new release is serving")
        j.equal(title(j, phone, sent), sent.title, "no message is lost across the failed start")
        j.equal(managed.backups(), backup, "the original backup is not replaced")
    finally:
        managed.stop()


REPLY_UNIT = "harklight-agent-replies.service"
LINGER_GUIDANCE = "Linux could not enable lingering. The Harklight reply service can start at sign-in."
# Records each wake the reply service gives Tightbeam, so a test can count them.
TIGHTBEAM = """#!/usr/bin/env python3
import json, os, sys
if sys.argv[1:] == ["gateway-version"]:
    print(json.dumps({"features": ["wake-successor-v1"]}))
    sys.exit(0)
assert sys.argv[1:3] == ["wake", "--session"], sys.argv
_, payload = sys.stdin.read().split("\\n", 1)
with open(os.environ["HOME"] + "/tightbeam-wakes", "a") as f:
    print(json.dumps([sys.argv[3], json.loads(payload)]), file=f)
print(json.dumps({"wakeId": "w_%d" % os.getpid()}))
"""


def log_in_again(j):
    """A new login session for this user: SSH to this machine with a throwaway key."""
    home = pwd.getpwuid(os.getuid()).pw_dir
    key = j.path("login-key")
    command(j, ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", key], clean_env(home))
    with open(key + ".pub") as f:
        public = f.read()
    os.makedirs(f"{home}/.ssh", mode=0o700, exist_ok=True)
    authorized = f"{home}/.ssh/authorized_keys"
    with open(authorized, "a") as f:
        f.write(public)
    os.chmod(authorized, 0o600)
    try:
        return command(j, ["ssh", "-i", key, "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=no",
                           "-o", "UserKnownHostsFile=/dev/null", "localhost", "true"], clean_env(home)).returncode == 0
    finally:
        with open(authorized) as f:
            kept = [line for line in f if line != public]
        with open(authorized, "w") as f:
            f.writelines(kept)


def real_service(j):
    """The Agent's reply service under the real systemd user manager with lingering."""
    if os.environ.get("HARKLIGHT_E2E_REAL_SERVICE") != "1":
        raise NotRun("set HARKLIGHT_E2E_REAL_SERVICE=1 on a disposable Linux machine to use its systemd user manager")
    if sys.platform != "linux":
        raise NotRun("the real-service mode drives the Linux systemd user manager")
    origin = "agent:fixture:main s_origin"
    wakes = f"{j.home}/tightbeam-wakes"
    tools = j.path("service-tools")
    os.makedirs(tools)
    with open(f"{tools}/tightbeam", "w") as f:
        f.write(TIGHTBEAM)
    os.chmod(f"{tools}/tightbeam", 0o755)
    j.stands_in.append("Tightbeam CLI")
    host = clean_env(j.home)

    def run(*argv, env=None):
        return command(j, argv, env or host)

    def manager():
        uid = os.getuid()
        return int(run("systemctl", "show", f"user@{uid}.service", "--property=MainPID", "--value").stdout.strip() or 0)

    def service_pid():
        done = run("systemctl", "--user", "show", REPLY_UNIT, "--property=MainPID", "--value")
        return int(done.stdout.strip() or 0) if done.returncode == 0 else 0

    def linger():
        return run("loginctl", "show-user", str(os.getuid()), "--property=Linger", "--value").stdout.strip()

    sender_identity = j.agent("service")
    phone = j.device()
    data = f"{j.home}/.local/share/harklight-agent/identity"
    shutil.copytree(sender_identity.env["HARKLIGHT_IDENTITY_DIR"], data)
    shutil.copyfile(sender_identity.env["HARKLIGHT_CA_FILE"], f"{data}/invitation-ca.pem")
    with open(f"{data}/server.json") as f:
        server = json.load(f)
    server["device_port"] = int(sender_identity.env["HARKLIGHT_DEVICE_PORT"])
    with open(f"{data}/server.json", "w") as f:
        json.dump(server, f)
    agent = j.client(env={"PATH": f"{tools}:{os.environ['PATH']}"}, name="service")

    def answered_once(when):
        sent = j.send(agent.with_env(TIGHTBEAM_HARKLIGHT_SESSION=origin), "--choice", "Proceed", "--choice", "Defer")
        phone.ok("answer", "--item-id", sent.item, "--request-revision", "1", "--choice", "choice-1")

        def outcome():
            message = agent.ok("message-get", "--item-id", sent.item).get("message") or {}
            return ((message.get("terminal") or {}).get("delivery") or {}).get("outcome")
        wait_until(lambda: outcome() == "handed", f"the answer {when} is handed to the session")
        recorded = [session for session, update in json_lines(open(wakes).read())
                    if update["session_handle"] == sent.session]
        j.equal(recorded, [origin], f"the answer {when} wakes the originating session exactly once")

    try:
        j.equal(run("loginctl", "disable-linger").returncode, 0, "start with lingering off")
        j.equal(linger(), "no", "lingering is off before setup")
        setup = agent.run("setup")
        j.equal(setup.code, 0, "setup finishes with no input and no terminal")
        j.equal(linger(), "yes", "setup turns lingering on by itself")
        unit = f"{j.home}/.config/systemd/user/{REPLY_UNIT}"
        j.check(os.path.isfile(unit), "setup installs the systemd user unit")
        j.equal(run("systemctl", "--user", "is-enabled", REPLY_UNIT).stdout.strip(), "enabled",
                "the unit starts with the user manager")
        pid = service_pid()
        j.check(pid, "the reply service is running under systemd")
        with open(f"/proc/{pid}/cgroup") as f:
            cgroup = f.read()
        j.check(f"/user@{os.getuid()}.service/" in cgroup and os.getsid(pid) != os.getsid(0),
                "the service belongs to the user manager, not to the shell that ran setup")

        answered_once("before the restart")

        # Restart the user session: the user manager exits, and a new login starts it again.
        before = manager()
        run("systemctl", "--user", "exit")
        wait_until(lambda: manager() != before and not os.path.exists(f"/proc/{pid}"), "the user manager stops")
        j.check(log_in_again(j), "the user logs in again")
        wait_until(lambda: manager() not in (0, before), "the user manager starts again")
        wait_until(lambda: service_pid() not in (0, pid), "the reply service starts with the user manager")
        answered_once("after the restart")

        # Without lingering, and with a refused request to turn it on, setup says so.
        j.equal(run("loginctl", "disable-linger").returncode, 0, "lingering can be turned off")
        j.equal(linger(), "no", "lingering is off")
        refused = agent.with_env(DBUS_SYSTEM_BUS_ADDRESS="unix:path=/nonexistent").run("setup")
        j.check(refused.code == 0 and LINGER_GUIDANCE in refused.err,
                "with lingering off, setup shows the lingering guidance instead of failing silently")
        j.check(os.path.isfile(unit) and service_pid(), "the service is still installed and running")
    finally:
        run("loginctl", "enable-linger")
        agent.run("service", "uninstall")


JOURNEYS = [
    Journey("IN-01 install and start from the packages", ["install"], from_package),
    Journey("IN-01b the installer upgrades a running install", ["install"], upgrade),
    Journey("IN-01c a release that fails to start keeps the state", ["install"], failed_start),
    Journey("IN-01d the Agent's reply service runs under the real systemd user manager", ["install"], real_service),
]
