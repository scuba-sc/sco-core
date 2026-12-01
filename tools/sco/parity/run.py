# SPDX-License-Identifier: GPL-3.0-only
"""Compare sco's stdio MCP replies with the Python reference server."""

import argparse
from collections import Counter
from contextlib import contextmanager, ExitStack
import io
import itertools
import json
import os
from pathlib import Path
import queue
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading
import time


HERE = Path(__file__).resolve().parent
SCO_DIR = HERE.parent
ROOT = SCO_DIR.parents[1]
SERVER = ROOT / "tools/sco-core-mcp/server.py"
DEFINITIONS = SCO_DIR / "crates/sco-discovery/data/tool-definitions.json"
BINARY = SCO_DIR / "target/release" / ("sco.exe" if os.name == "nt" else "sco")
PROFILES = ("default", "minimal", "no-root", "kit")
TIMEOUT = 15
MAX_RESPONSE = 4 * 1024 * 1024
EOF = object()
MISSING = object()


class Failure(Exception):
    """A failed check, not a Python traceback."""


CHECK_ERRORS = (Failure, OSError, ValueError, KeyError, RecursionError, subprocess.SubprocessError)


def require(condition, message):
    if not condition:
        raise Failure(message)


def unique_object(pairs):
    result = dict(pairs)
    if len(result) != len(pairs):
        raise ValueError("duplicate JSON object key")
    return result


def reject_constant(token):
    raise ValueError(f"invalid JSON constant {token}")


def decode(data):
    return json.loads(data.decode("utf-8"), object_pairs_hook=unique_object, parse_constant=reject_constant)


def server_env():
    env = os.environ.copy()
    env.pop("SCO_CORE_CATALOGUE", None)
    return env


class Rpc:
    """One process; neither a blocked pipe write nor a partial stdout line blocks the caller."""

    def __init__(self, command, cwd=ROOT, env=None):
        self.proc = subprocess.Popen(command, cwd=cwd, env=server_env() if env is None else env,
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.incoming = queue.Queue(maxsize=4)
        self.outgoing = queue.SimpleQueue()
        self.stopping = threading.Event()
        self.input_closed = self.finished = False
        self.last_id = None
        threading.Thread(target=self._read_loop, daemon=True).start()
        threading.Thread(target=self._write_loop, daemon=True).start()

    def _publish(self, event):
        while not self.stopping.is_set():
            try:
                self.incoming.put(event, timeout=0.1)
                return
            except queue.Full:
                continue

    def _read_loop(self):
        try:
            with self.proc.stdout as stream:
                while not self.stopping.is_set():
                    line = stream.readline(MAX_RESPONSE + 1)
                    if not line:
                        break
                    if len(line) > MAX_RESPONSE or not line.endswith(b"\n"):
                        self._publish(Failure("reply exceeds 4 MiB or is not LF-terminated"))
                        return
                    self._publish(line)
        except OSError as error:
            self._publish(Failure(f"stdout read failed ({type(error).__name__})"))
        finally:
            self._publish(EOF)

    def _write_loop(self):
        try:
            with self.proc.stdin as stream:
                for frame in iter(self.outgoing.get, None):
                    if self.stopping.is_set():
                        return
                    stream.write(frame)
                    stream.flush()
        except OSError as error:
            self._publish(Failure(f"stdin write failed ({type(error).__name__})"))

    def send(self, message):
        if "id" in message:
            self.last_id = message["id"]
        self.outgoing.put((json.dumps(message, separators=(",", ":"), allow_nan=False) + "\n").encode("ascii"))

    def end_input(self):
        if not self.input_closed:
            self.input_closed = True
            self.outgoing.put(None)

    def read(self, allow_eof=False, deadline=None):
        deadline = time.monotonic() + TIMEOUT if deadline is None else deadline
        try:
            event = self.incoming.get(timeout=max(0, deadline - time.monotonic()))
        except queue.Empty:
            raise Failure(f"timed out waiting for an LF-terminated reply or EOF ({TIMEOUT}s)") from None
        if isinstance(event, Failure):
            raise event
        if event is EOF:
            try:
                status = self.proc.wait(timeout=max(0, deadline - time.monotonic()))
            except subprocess.TimeoutExpired:
                raise Failure("stdout closed but server did not exit") from None
            self.finished = True
            require(status == 0, f"server exited {status}")
            require(allow_eof, "server exited before replying")
            return EOF
        try:
            return decode(event)
        except (ValueError, RecursionError) as error:
            raise Failure(f"reply is not UTF-8 JSON ({type(error).__name__})") from None

    def initialize(self):
        self.send({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "sco-parity", "version": "1"}}})
        result = rpc_result(self.read(), 0)
        require(result.get("protocolVersion") == "2025-11-25", "legacy initialize did not negotiate 2025-11-25")
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def stop(self):
        self.stopping.set()
        self.end_input()
        if self.proc.poll() is None:
            self.proc.kill()
        self.proc.wait(timeout=TIMEOUT)

    def close(self):
        try:
            if not self.finished:
                self.end_input()
                extra = self.read(allow_eof=True)
                if extra is not EOF:
                    raise Failure("unexpected trailing reply: " + mismatch((), MISSING, extra))
        except Failure as error:
            raise Failure(f"after request {clipped(self.last_id)}: {error}") from None
        finally:
            self.stop()

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc, traceback):
        if exc_type is None:
            self.close()
        else:
            self.stop()


def rpc_result(reply, request_id):
    require(isinstance(reply, dict) and reply.get("jsonrpc") == "2.0" and "error" not in reply and
            type(reply.get("id")) is type(request_id) and reply["id"] == request_id and
            isinstance(reply.get("result"), dict), "expected a JSON-RPC result with the request id")
    return reply["result"]


def list_server(command, cwd, env=None):
    with Rpc(command, cwd, env) as rpc:
        rpc.initialize()
        rpc.send({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
        return rpc_result(rpc.read(), 1)


def tool_names(listing):
    tools = listing.get("tools")
    require(isinstance(tools, list) and all(isinstance(t, dict) and isinstance(t.get("name"), str) for t in tools),
            "tools/list did not return an array of named tools")
    return [tool["name"] for tool in tools]


def modes(profile):
    return ("embedded", "disk") if profile in ("minimal", "default") else ("disk",)


def command(profile, mode, candidate):
    flags = ["--minimal-tools"] if profile == "minimal" else []
    if mode != "embedded":
        directory = "kit" if profile == "kit" else "embed"
        flags += ["--catalogue", str(SCO_DIR / "target" / directory / "sdk-catalogue.json")]
        if profile in ("default", "minimal"):
            flags += ["--repo-root", str(ROOT)]
    if mode == "python":
        return [sys.executable, "-B", str(SERVER), *flags]
    if candidate is None:
        return [str(BINARY), "mcp", *flags]
    # The option is a complete server command, not shell source. Let CreateProcess
    # preserve native quoting and backslashes on Windows, including quoted paths.
    if os.name == "nt":
        return candidate + (" " + subprocess.list2cmdline(flags) if flags else "")
    return [*shlex.split(candidate), *flags]


def raw_lines(case):
    # Frame strings are raw chunks, including their own line endings. Keep a
    # fragment across chunk boundaries and deliver the last one at EOF as-is.
    pending = bytearray()
    for text in case["frames"]:
        for part in io.BytesIO(text.encode("utf-8", "surrogatepass")):
            if not pending and part.endswith(b"\n"):
                yield part
            else:
                pending.extend(part)
                if pending.endswith(b"\n"):
                    yield bytes(pending)
                    pending.clear()
    if pending:
        yield bytes(pending)


def response_methods(case):
    if "frames" not in case:
        return ["tools/call"]
    methods = []
    for line in raw_lines(case):
        try:
            frame = decode(line) if len(line) <= 65536 else None
        except (ValueError, RecursionError):
            frame = None
        if isinstance(frame, dict) and frame.get("jsonrpc") == "2.0" and isinstance(frame.get("method"), str):
            if "id" not in frame:
                continue  # A structurally valid notification has no reply, even with invalid params.
            if type(frame["id"]) in (int, str):
                methods.append(frame["method"])
                continue
        methods.append(None)  # Invalid frame, not an initialize request.
    return methods


class Replay:
    """One implementation; each profile has its own ordered stream of at most 100 calls."""

    def __init__(self, mode, candidate):
        self.mode, self.candidate = mode, candidate
        self.shared = {}

    def answer(self, case):
        profile = case.get("profile", "default")
        cmd = command(profile, self.mode, self.candidate)
        if "frames" in case:
            with Rpc(cmd) as rpc:
                count = 0
                for line in raw_lines(case):
                    rpc.outgoing.put(line)
                    count += 1
                rpc.end_input()
                replies = []
                while True:
                    reply = rpc.read(allow_eof=True)
                    if reply is EOF:
                        return replies
                    if len(replies) == count:
                        raise Failure("extra session reply: " + mismatch((), MISSING, reply))
                    replies.append(reply)
        params = {"name": case["tool"]}
        if "arguments" in case:
            params["arguments"] = case["arguments"]
        request = {"jsonrpc": "2.0", "id": case["id"], "method": "tools/call", "params": params}
        if case.get("fresh"):
            with Rpc(cmd) as rpc:
                rpc.initialize()
                rpc.send(request)
                return [rpc.read()]
        if profile in self.shared and self.shared[profile][1] == 100:
            self.shared.pop(profile)[0].close()
        if profile not in self.shared:
            self.shared[profile] = (Rpc(cmd), 0)
        rpc, count = self.shared[profile]
        try:
            if not count:
                rpc.initialize()
            self.shared[profile] = (rpc, count + 1)
            rpc.send(request)
            return [rpc.read()]
        except BaseException:
            self.shared.pop(profile)
            rpc.stop()
            raise

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc, traceback):
        # Close all profiles, even if one reports unsolicited output or a bad exit.
        with ExitStack() as stack:
            for rpc, _ in self.shared.values():
                stack.callback(rpc.close if exc_type is None else rpc.stop)


def changes(left, right, path=()):
    if left is right:
        return
    if isinstance(left, dict) and isinstance(right, dict):
        for key in itertools.chain(left, (k for k in right if k not in left)):
            yield from changes(left.get(key, MISSING), right.get(key, MISSING), (*path, key))
    elif isinstance(left, list) and isinstance(right, list):
        for i, (a, b) in enumerate(itertools.zip_longest(left, right, fillvalue=MISSING)):
            yield from changes(a, b, (*path, str(i)))
    elif (type(left) is bool) != (type(right) is bool) or left != right:
        yield path, left, right


def clipped(value):
    text = "<missing>" if value is MISSING else json.dumps(value, separators=(",", ":"), ensure_ascii=True)
    return text if len(text) <= 300 else text[:297] + "..."


def mismatch(path, expected, actual):
    pointer = "".join("/" + key.replace("~", "~0").replace("/", "~1") for key in path)
    return f"pointer={json.dumps(pointer)} expected={clipped(expected)} actual={clipped(actual)}"


def equal(expected, actual):
    first = next(changes(expected, actual), None)
    if first is not None:
        raise Failure(mismatch(*first))


def error_code(reply):
    if (isinstance(reply, dict) and reply.get("jsonrpc") == "2.0" and "id" in reply and
            type(reply["id"]) in (int, str, type(None)) and "result" not in reply and
            isinstance(reply.get("error"), dict) and type(reply["error"].get("code")) is int and
            isinstance(reply["error"].get("message"), str)):
        return reply["error"]["code"]
    return None


def outcome(reply, case_id):
    if error_code(reply) is not None:
        equal(case_id, reply["id"])
        return "invalid"
    result = rpc_result(reply, case_id)
    require(type(result.get("isError")) is bool, "reference result lacks a boolean isError")
    return "refused" if result["isError"] else "ok"


def at(value, path):
    for key in path:
        if isinstance(value, dict):
            value = value.get(key, MISSING)
        elif isinstance(value, list) and re.fullmatch(r"0|[1-9][0-9]*", key) and int(key) < len(value):
            value = value[int(key)]
        else:
            return MISSING
    return value


class Policy:
    def __init__(self, ids):
        policy = decode((HERE / "differences.json").read_bytes())
        require(isinstance(policy, dict) and set(policy) == {"differences"} and isinstance(policy["differences"], list),
                "invalid differences.json document")
        self.by_case = {}
        self.used = set()
        for i, entry in enumerate(policy["differences"], 1):
            require(isinstance(entry, dict) and set(entry) == {"case", "pointer", "class", "reason"} and
                    all(isinstance(v, str) for v in entry.values()), f"invalid difference entry {i}")
            case, pointer, kind = entry["case"], entry["pointer"], entry["class"]
            require(case in ids and entry["reason"].strip() and
                    kind in ("initialize-envelope", "sdk-error-wording", "python-not-reproducible"),
                    f"invalid case, reason or class in difference entry {i}")
            require((not pointer or pointer.startswith("/")) and not re.search(r"~(?![01])", pointer),
                    f"invalid JSON pointer in difference entry {i}")
            path = tuple(k.replace("~1", "/").replace("~0", "~") for k in pointer.split("/")[1:])
            self.by_case.setdefault(case, []).append((path, kind, i))
        for rules in self.by_case.values():
            rules.sort(key=lambda rule: -len(rule[0]))  # A redundant broader exception is not automatically used.

    def needs_repeat(self, case):
        return any(kind == "python-not-reproducible" for _, kind, _ in self.by_case.get(case, ()))

    def compare(self, case, methods, expected, actual, repeated):
        for index, (left, right) in enumerate(itertools.zip_longest(expected, actual, fillvalue=MISSING)):
            if left is MISSING or right is MISSING:
                raise Failure(f"reply {index + 1}: " + mismatch((), left, right))
            eligible = []
            for path, kind, number in self.by_case.get(case, ()):
                if kind == "initialize-envelope":
                    allowed = (methods[index] == "initialize" and isinstance(right, dict) and
                               right.get("jsonrpc") == "2.0" and type(right.get("id")) is type(left["id"]) and
                               right.get("id") == left["id"] and ("result" in right) != ("error" in right))
                elif kind == "sdk-error-wording":
                    code = error_code(left)
                    allowed = code is not None and code == error_code(right)
                else:
                    allowed = repeated is not None and next(changes(at(left, path), at(repeated[index], path)), None) is not None
                if allowed:
                    eligible.append((path, number))
            for path, a, b in changes(left, right):
                for scope, number in eligible:
                    if path[:len(scope)] == scope:
                        self.used.add(number)
                        break
                else:
                    raise Failure(f"reply {index + 1}: " + mismatch(path, a, b))

    def finish(self, ids):
        unused = [f"{case} (entry {number})" for case in ids for _, _, number in self.by_case.get(case, ())
                  if number not in self.used]
        require(not unused, "difference entries excused nothing: " + ", ".join(unused))


def load_cases(path):
    cases = {}
    with path.open("rb") as stream:
        for i, line in enumerate(stream, 1):
            try:
                case = decode(line)
            except (ValueError, RecursionError) as error:
                raise Failure(f"corpus line {i}: invalid JSON ({type(error).__name__})") from None
            require(isinstance(case, dict) and isinstance(case.get("id"), str) and case["id"] and
                    isinstance(case.get("note"), str) and case["note"].strip(), f"corpus line {i}: missing id or note")
            label = case["id"]
            require(label not in cases, f"duplicate case id {label}")
            require(case.get("profile", "default") in PROFILES and type(case.get("fresh", False)) is bool,
                    f"{label}: invalid profile or fresh flag")
            if "frames" in case:
                require(isinstance(case["frames"], list) and all(isinstance(v, str) for v in case["frames"]) and
                        not any(k in case for k in ("tool", "arguments", "expect")), f"{label}: invalid session case")
            else:
                require(isinstance(case.get("tool"), str) and case["tool"] and case.get("expect") in ("ok", "refused", "invalid"),
                        f"{label}: invalid call case")
            cases[label] = case
    return cases


class StopGate(Exception):
    pass


class Gate:
    def __init__(self, keep_going):
        self.keep_going = keep_going
        self.counts = Counter()

    def line(self, status, label, detail=""):
        self.counts[status] += 1
        line = f"{status} {label}" + (f": {detail}" if detail else "")
        print(line.replace("\r", "\\r").replace("\n", "\\n"), flush=True)
        if status == "FAIL" and not self.keep_going:
            raise StopGate

    def check(self, label, fn):
        try:
            result = fn()
        except CHECK_ERRORS as error:
            self.line("FAIL", label, str(error))
            return False
        self.line("PASS", label, result or "")
        return True

    @contextmanager
    def group(self, label):
        try:
            yield
        except CHECK_ERRORS as error:
            self.line("FAIL", label, str(error))


def script(path, *args):
    proc = subprocess.run([sys.executable, "-B", path, *args], cwd=ROOT, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, encoding="utf-8", errors="replace")
    last = proc.stdout.rstrip().splitlines()[-1:] or ["no output"]
    require(proc.returncode == 0, f"exit {proc.returncode}: {last[0][:300]}")
    return last[0]


def standalone(names):
    with tempfile.TemporaryDirectory(prefix="sco-alone-") as temp:
        folder = Path(temp).resolve()
        require(not folder.is_relative_to(ROOT), "standalone temporary directory must be outside the checkout")
        exe = shutil.copy2(BINARY, folder / BINARY.name)
        env = server_env()
        for key in ("SCO_EMBED_ROOT", "SCO_EMBED_CATALOGUE", "SCO_EMBED_WORKFLOWS", "PYTHONHOME", "PYTHONPATH", "OLDPWD"):
            env.pop(key, None)
        env.update(PATH=str(folder), PWD=str(folder))
        equal(names, tool_names(list_server([exe, "mcp"], folder, env)))
    return f"{len(names)} tools with only the executable present"


def execute(args, gate):
    gate.check("tool definitions", lambda: script(HERE / "export_tool_defs.py", "--check"))
    if args.candidate is None:
        if not gate.check("release build", lambda: script(SCO_DIR / "build.py")):
            return
    else:
        gate.line("SKIP", "release build", "--candidate")
    defs = decode(DEFINITIONS.read_bytes())
    default = defs["minimal"] + defs["extended"] + defs["workflow"]
    names = tool_names({"tools": default})
    for profile in PROFILES:
        expected = {"tools": defs["minimal"] if profile == "minimal" else default}
        try:
            listing = list_server(command(profile, "python", None), ROOT)
        except CHECK_ERRORS as error:
            gate.line("FAIL", f"tools/list {profile} [python]", str(error))
            continue
        gate.check(f"tools/list {profile} [python]", lambda: equal(expected, listing))
        for mode in modes(profile):
            gate.check(f"tools/list {profile} [{mode}]", lambda: equal(listing, list_server(command(profile, mode, args.candidate), ROOT)))

    corpus = load_cases(args.corpus)
    policy = Policy(corpus)
    cases = [case for label, case in corpus.items() if label.startswith(args.only)]
    require(cases, "no cases selected")
    coverage = Counter()
    with gate.group("corpus replay"), ExitStack() as stack:
        oracle = stack.enter_context(Replay("python", None))
        repeat = (stack.enter_context(Replay("python", None)) if any(policy.needs_repeat(c["id"]) for c in cases) else None)
        peers = {m: stack.enter_context(Replay(m, args.candidate)) for m in ("embedded", "disk")}
        for case in cases:
            label = case["id"]
            profile = case.get("profile", "default")
            try:
                expected = oracle.answer(case)
                # Repeat the same preceding calls, not just the potentially unstable one.
                repeated = repeat.answer(case) if repeat is not None else None
                methods = response_methods(case)
                require(len(methods) == len(expected), "cannot associate Python replies with their requests")
                require(repeated is None or len(repeated) == len(expected), "the two Python runs returned different reply counts")
                if "expect" in case:
                    observed = outcome(expected[0], label)
                    if profile == "default":
                        coverage[(case["tool"], observed == "ok")] += 1
                    gate.check(f"{label} [expect]", lambda: equal(case["expect"], observed))
            except CHECK_ERRORS as error:
                gate.line("FAIL", f"{label} [python]", str(error))
                continue
            for mode in modes(profile):
                gate.check(f"{label} [{profile}/{mode}]", lambda: policy.compare(
                    label, methods, expected, peers[mode].answer(case), repeated))
    if args.only:
        gate.line("SKIP", "full coverage", "--only selects a diagnostic subset")
    else:
        for name in names:
            ok, bad = coverage[name, True], coverage[name, False]
            gate.line("PASS" if ok >= 2 and bad >= 2 else "FAIL", f"coverage {name}", f"{ok} ok, {bad} refused/invalid (need 2 each)")
    gate.check("selected difference entries" if args.only else "difference entries", lambda: policy.finish(c["id"] for c in cases))
    if args.candidate is None:
        gate.check("standalone", lambda: standalone(names))
    else:
        gate.line("SKIP", "standalone", "--candidate")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", metavar="COMMAND", help="full MCP server command instead of 'sco mcp'; skips build and standalone")
    parser.add_argument("--only", default="", metavar="PREFIX", help="replay matching case IDs instead of checking full-corpus coverage")
    parser.add_argument("--keep-going", action="store_true", help="continue independent checks after a failure")
    parser.add_argument("--corpus", type=Path, default=HERE / "cases.jsonl", help="read cases from this JSONL file")
    args = parser.parse_args(argv)
    gate = Gate(args.keep_going)
    try:
        try:
            execute(args, gate)
        except CHECK_ERRORS as error:
            gate.line("FAIL", "parity gate", str(error))
    except StopGate:
        pass
    print(f"summary: {gate.counts['PASS']} passed, {gate.counts['FAIL']} failed, {gate.counts['SKIP']} skipped")
    return int(gate.counts["FAIL"] != 0)


if __name__ == "__main__":
    sys.exit(main())
