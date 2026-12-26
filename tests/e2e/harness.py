"""What every journey uses: the stack, the real Agent, and checks.

Everything about a Server comes from stack.json, and a stack changes only through
the fixture's verbs.
"""
import http.client
import json
import os
import queue
import shlex
import shutil
import socket
import ssl
import subprocess
import threading
import time
import uuid

import proxy

# How long a step may take before the journey fails. Steps wait for a condition
# and finish as soon as it holds.
DEADLINE = 60


class Failed(Exception):
    pass


def wait_until(condition, what, deadline=DEADLINE):
    """Return the first truthy value of condition()."""
    end = time.monotonic() + deadline
    while True:
        value = condition()
        if value:
            return value
        if time.monotonic() >= end:
            raise Failed(f"timed out after {deadline}s waiting for {what}")
        time.sleep(0.1)


def json_lines(text):
    values = []
    for line in text.splitlines():
        try:
            values.append(json.loads(line))
        except ValueError:
            pass
    return values


class Result:
    def __init__(self, code, out, err):
        self.code, self.out, self.err = code, out, err
        self.lines = json_lines(out)

    @property
    def json(self):
        if not self.lines:
            raise Failed(f"no JSON in output: {self.out[-500:]!r} {self.err[-500:]!r}")
        return self.lines[-1]

    @property
    def text(self):
        return self.out + self.err


class Stream:
    """A running command whose stdout lines are read as they arrive."""

    def __init__(self, process, log):
        self.process, self.log = process, log
        self.seen, self.errors = [], []
        self._lines = queue.Queue()
        self._threads = [
            threading.Thread(target=self._read, args=(process.stdout, self._lines.put), daemon=True),
            threading.Thread(target=self._read, args=(process.stderr, self.errors.append), daemon=True),
        ]
        for thread in self._threads:
            thread.start()

    def _read(self, pipe, put):
        for line in pipe:
            self.log(f"  | {line.rstrip()}")
            put(line.rstrip("\n"))

    def line(self, matches, what, deadline=DEADLINE):
        """The first new line for which matches(text) is truthy."""
        end = time.monotonic() + deadline
        while True:
            try:
                text = self._lines.get(timeout=0.1)
            except queue.Empty:
                if self.process.poll() is not None and self._lines.empty():
                    self._threads[0].join(1)
                    if self._lines.empty():
                        raise Failed(f"command exited {self.process.returncode} before {what}: "
                                     f"{' '.join(self.errors)[-500:]}")
            else:
                self.seen.append(text)
                if matches(text):
                    return text
            if time.monotonic() >= end:
                raise Failed(f"timed out after {deadline}s waiting for {what}; saw {self.seen[-5:]}")

    def event(self, matches, what, deadline=DEADLINE):
        """The first new JSON line for which matches(value) is truthy."""
        def parsed(text):
            try:
                return matches(json.loads(text))
            except (ValueError, KeyError, TypeError):
                return False
        return json.loads(self.line(parsed, what, deadline))

    def wait(self, deadline=DEADLINE):
        try:
            code = self.process.wait(deadline)
        except subprocess.TimeoutExpired:
            raise Failed(f"command still running after {deadline}s")
        for thread in self._threads:
            thread.join(5)
        while not self._lines.empty():
            self.seen.append(self._lines.get())
        return Result(code, "\n".join(self.seen), "\n".join(self.errors))

    def stop(self):
        if self.process.poll() is None:
            self.process.kill()
            self.process.wait()


class Client:
    """The real harklight-agent binary with one identity's environment."""

    def __init__(self, journey, binary, env, name):
        self.journey, self.binary, self.env, self.name = journey, binary, dict(env), name

    def environ(self):
        base = {k: v for k, v in os.environ.items() if not k.startswith("HARKLIGHT_")}
        base.update(HOME=self.journey.home, XDG_DATA_HOME=f"{self.journey.home}/.local/share",
                    XDG_STATE_HOME=f"{self.journey.home}/.local/state",
                    CODEX_HOME=f"{self.journey.home}/.codex")
        base.update(self.env)
        return base

    def with_env(self, **env):
        return Client(self.journey, self.binary, {**self.env, **env}, self.name)

    def without_env(self, *names):
        return Client(self.journey, self.binary,
                      {k: v for k, v in self.env.items() if k not in names}, self.name)

    def run(self, *args, deadline=DEADLINE, stdin=None):
        args = [str(a) for a in args]
        self.journey.log(f"$ [{self.name}] harklight-agent {' '.join(args)}")
        try:
            done = subprocess.run([self.binary, *args], env=self.environ(), capture_output=True,
                                  text=True, timeout=deadline, input=stdin,
                                  stdin=None if stdin is not None else subprocess.DEVNULL)
        except subprocess.TimeoutExpired:
            raise Failed(f"`{args[0]}` did not finish within {deadline}s")
        self.journey.log(f"  exit {done.returncode}\n  {done.stdout[-4000:]}{done.stderr[-2000:]}")
        return Result(done.returncode, done.stdout, done.stderr)

    def ok(self, *args, **kw):
        """Run and require success; the last JSON line of the output."""
        result = self.run(*args, **kw)
        if result.code != 0:
            raise Failed(f"[{self.name}] {' '.join(map(str, args[:3]))} exited {result.code}: {result.text[-600:]}")
        return result.json

    def lines(self, *args, **kw):
        result = self.run(*args, **kw)
        if result.code != 0:
            raise Failed(f"[{self.name}] {' '.join(map(str, args[:3]))} exited {result.code}: {result.text[-600:]}")
        return result.lines

    def exits(self, code, *args, **kw):
        result = self.run(*args, **kw)
        if result.code != code:
            raise Failed(f"[{self.name}] {' '.join(map(str, args[:3]))} exited {result.code}, expected {code}: "
                         f"{result.text[-600:]}")
        return result

    def refused(self, *args, **kw):
        """A definite refusal: exit 2."""
        return self.exits(2, *args, **kw)

    def stream(self, *args, stdin=False):
        args = [str(a) for a in args]
        self.journey.log(f"$ [{self.name}] harklight-agent {' '.join(args)}   (running)")
        process = subprocess.Popen([self.binary, *args], env=self.environ(), stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True, bufsize=1,
                                   stdin=subprocess.PIPE if stdin else subprocess.DEVNULL)
        stream = Stream(process, self.journey.log)
        self.journey.streams.append(stream)
        return stream


class HostedPerson(Client):
    """The person on a Hosted stack, through the Web inbox; a browser step takes longer."""

    def run(self, *args, deadline=180, stdin=None):
        return super().run(*args, deadline=deadline, stdin=stdin)


class Suite:
    """One run of the suite against one stack."""

    def __init__(self, stack_path, tool, agent, out):
        self.stack_path, self.tool, self.agent, self.out = stack_path, tool, agent, out
        self.root = self.stack()["root"]
        self.token = uuid.uuid4().hex[:8]

    def stack(self):
        with open(self.stack_path) as f:
            return json.load(f)


class Journey:
    """One journey's view of the suite: its log, its checks and its identities."""

    def __init__(self, suite, ident):
        self.suite, self.id = suite, ident
        self.token = f"{ident.lower()}-{suite.token}"
        self.evidence = f"{suite.out}/evidence/{ident}"
        shutil.rmtree(self.evidence, ignore_errors=True)
        os.makedirs(self.evidence)
        self.work = f"{suite.root}/suite/{self.token}"
        self.home = f"{self.work}/home"
        os.makedirs(self.home)
        self.checks, self.streams, self.proxies = [], [], []
        self.stands_in = []
        self._log = open(f"{self.evidence}/commands.log", "w")
        self._lock = threading.Lock()
        self._count = 0

    def log(self, text):
        with self._lock:
            if not self._log.closed:
                self._log.write(text + "\n")
                self._log.flush()

    def close(self):
        for stream in self.streams:
            stream.stop()
        for each in self.proxies:
            each.close()
        self._log.close()

    # ---- checks
    def check(self, condition, detail):
        self.checks.append({"pass": bool(condition), "detail": detail})
        self.log(f"{'ok  ' if condition else 'FAIL'} {detail}")
        if not condition:
            raise Failed(detail)

    def equal(self, actual, expected, detail):
        if actual != expected:
            self.check(False, f"{detail}: expected {expected!r}, got {actual!r}")
        self.check(True, detail)

    # ---- unique names
    def unique(self, text):
        self._count += 1
        return f"{text} {self.token}-{self._count}"

    def sender(self, text="sender"):
        self._count += 1
        return f"app:e2e/{text}-{self.token}-{self._count}"

    def path(self, name, data=None):
        path = f"{self.work}/{name}"
        if data is not None:
            with open(path, "wb") as f:
                f.write(data if isinstance(data, bytes) else data.encode())
        return path

    # ---- the stack, through the fixture's verbs only
    def fixture(self, verb, *args, server="main"):
        argv = [self.suite.tool, verb, "--root", self.suite.root]
        if verb != "down":
            argv += ["--server", server]
        argv += [str(a) for a in args]
        self.log(f"$ stack {' '.join(argv[1:])}")
        done = subprocess.run(argv, capture_output=True, text=True, timeout=600)
        self.log(f"  exit {done.returncode}\n  {done.stdout[-2000:]}{done.stderr[-2000:]}")
        if done.returncode != 0:
            raise Failed(f"stack {verb} failed: {(done.stdout + done.stderr)[-600:]}")
        return done.stdout

    def server(self, name="main"):
        return self.suite.stack()["servers"][name]

    def extra_server(self, label, *up_args, package=None, people="owner"):
        """Another Server in the same stack root, for start-up settings the main one lacks.

        It runs the main Server's package unless `package` names another. The
        runner's `down` removes it with the rest of the stack.
        """
        name = f"{label}-{self.suite.token}"
        self.fixture("up", "--server-package", package or self.server()["package_dir"],
                     "--people", people, *up_args, server=name)
        return name

    def identity(self, kind, name="", server="main", person=None, binary=None):
        """Enrol a new identity through the fixture and return its client."""
        self._count += 1
        full = f"{name or kind}-{self.token}-{self._count}"
        binary = binary or self.suite.agent
        extra = ["--person", person] if person else []
        self.fixture("enroll", kind, full, "--agent", binary, *extra, server=server)
        for owner in self.server(server)["people"].values():
            if full in owner["identities"]:
                client = Client(self, binary, owner["identities"][full]["env"], name or kind)
                client.identity_name = full
                return client
        raise Failed(f"stack.json does not list {full}")

    def agent(self, name="agent", **kw):
        return self.identity("agent", name, **kw)

    def device(self, name="phone", **kw):
        """The person's own client, used through the Agent's person commands."""
        return self.identity("device", name, **kw)

    def hosted(self, name="agent", org=False):
        """A fresh account on a Hosted stack, an Agent connected to it, and the account's
        person, for a journey's Hosted leg. HARKLIGHT_E2E_HOSTED_STACK names the Hosted
        repository's `hosted-stack`, and --stack is that Hosted stack's stack.json.

        The person answers and Chats in the Hosted Web inbox through `hosted-stack person`,
        which takes the same person commands (inbox, person-reply, answer) as a device."""
        tool = os.environ["HARKLIGHT_E2E_HOSTED_STACK"]
        root = self.suite.root

        def stack(*args):
            argv = [tool, *args[:1], "--root", root, *args[1:]]
            self.log(f"$ hosted-stack {' '.join(argv[1:])}")
            done = subprocess.run(argv, capture_output=True, text=True, timeout=600)
            self.log(f"  exit {done.returncode}\n  {done.stdout[-2000:]}{done.stderr[-2000:]}")
            if done.returncode != 0:
                raise Failed(f"hosted-stack {args[0]} failed: {(done.stdout + done.stderr)[-600:]}")
            return json_lines(done.stdout)[-1]

        self._count += 1
        email = stack("account", *(["--org"] if org else []))["email"]
        connected = stack("connect-agent", "--email", email, "--name", f"{name}-{self.token}-{self._count}",
                          "--agent", self.suite.agent)
        enrolled = Client(self, self.suite.agent,
                          {k: v for k, v in connected["env"].items() if k != "HOME"}, name)
        # hosted-stack runs a browser, so it keeps this process's own HOME.
        person = self.path(f"person-{self._count}")
        with open(person, "w") as f:
            f.write(f'#!/bin/sh\nHOME={shlex.quote(os.environ["HOME"])} exec {shlex.quote(tool)} person '
                    f'--root {shlex.quote(root)} --email {shlex.quote(email)} -- "$@"\n')
        os.chmod(person, 0o700)
        return enrolled, HostedPerson(self, person, {}, "person")

    def client(self, env=None, name="bare", binary=None):
        """The Agent with no identity of the stack's (setup, enrolment)."""
        return Client(self, binary or self.suite.agent, env or {}, name)

    def through_proxy(self, client, server="main"):
        """The same client, reaching the Server through a proxy that can break the connection."""
        srv = self.server(server)
        faulty = proxy.Proxy(srv["connect"], srv["ports"]["device"])
        self.proxies.append(faulty)
        return client.with_env(HARKLIGHT_DEVICE_PORT=str(faulty.port)), faulty

    def device_connection(self, client, server="main"):
        """An HTTPS connection authenticated as the person's enrolled device."""
        srv = self.server(server)
        identity = client.env["HARKLIGHT_IDENTITY_DIR"]
        context = ssl.create_default_context(cafile=srv["ca_file"])
        context.load_cert_chain(f"{identity}/identity.pem", f"{identity}/identity.key")
        connection = http.client.HTTPSConnection(srv["name"], srv["ports"]["device"], context=context, timeout=30)
        # Connect to the stack's address while verifying the certificate's name.
        connection._create_connection = lambda address, *a, **kw: socket.create_connection(
            (srv["connect"], address[1]), *a, **kw)
        return connection

    def device_request(self, client, method, path, body=None, headers=None, server="main", raw=False):
        """One HTTPS request as the person's enrolled device, for what the app does
        and the Agent has no command for (push registration, focus, groups)."""
        connection = self.device_connection(client, server)
        headers = {"content-type": "application/json", **(headers or {})}
        if method in ("POST", "PUT", "PATCH", "DELETE"):
            headers.setdefault("idempotency-key", str(uuid.uuid4()))
        try:
            connection.request(method, path, None if body is None else json.dumps(body), headers)
            response = connection.getresponse()
            data = response.read()
            self.response_headers = response.headers
        finally:
            connection.close()
        self.log(f"$ [{client.name}] {method} {path} {json.dumps(body)}\n  {response.status} {data[:2000]!r}")
        if raw:  # a download: the bytes, with the headers in self.response_headers
            return response.status, data
        return response.status, json.loads(data) if data else None

    # ---- shared steps
    def send(self, agent, *args, kind="request", sender=None, title=None, session="new"):
        title = title or self.unique("Message")
        sent = agent.ok("send", "--session", session, "--sender-id", sender or self.sender(),
                        "--type", kind, "--title", title, *args)
        if sent.get("kind") != "committed":
            raise Failed(f"send did not commit: {sent}")
        return Sent(sent, title)

    def item(self, person, item_id):
        """The person's view of an item."""
        return person.ok("item-get", "--item-id", item_id)["item"]

    def next_changes(self, agent, *args, deadline=DEADLINE):
        """`listen --next`: waits for work and returns what it delivered."""
        return agent.lines("listen", "--next", *args, deadline=deadline)

    def listen_until(self, agent, matches, what, *args):
        """Repeat `listen --next` until a delivered line matches."""
        end = time.monotonic() + DEADLINE
        seen = []
        while time.monotonic() < end:
            for line in self.next_changes(agent, *args, deadline=max(1, end - time.monotonic())):
                seen.append(line)
                if _safe(matches, line):
                    return line, seen
        raise Failed(f"listen never delivered {what}; saw {json.dumps(seen)[-800:]}")


def _safe(matches, value):
    try:
        return matches(value)
    except (KeyError, TypeError, IndexError):
        return False


class Sent:
    def __init__(self, output, title):
        self.output, self.title = output, title
        self.item = output["item_id"]
        self.session = output["session_handle"]
        self.op = output["op_id"]
        self.message = output["response"]["message"]
