"""Fail-closed, offline compatibility validation for a new native fingerprint."""
import fcntl
import errno
import hashlib
import json
import os
from pathlib import Path
import signal
import shlex
import subprocess
import tempfile
import threading
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SCHEMA = 1
SOURCE = "COMPAT_WITNESS: AA AA aa DELETE .*"
REPLACED = "COMPAT_WITNESS: 猫🙂 猫🙂 aa  $&"
PAIRS = [("AA", "BB"), ("BB", "猫🙂"), ("DELETE", ""), (".*", "$&")]
RETRY_DELAYS = (0.2, 0.4, 0.8, 1.6, 2.0)
TRANSIENT_ERRNOS = {errno.EACCES, errno.ENOENT, errno.ETXTBSY, errno.ENOEXEC, errno.ESTALE}


class CompatibilityFailure(Exception):
    """A safe diagnostic containing no request data or credentials."""


class UpdateInProgress(CompatibilityFailure):
    pass


def sha256(path):
    with Path(path).open("rb") as stream:
        digest = hashlib.sha256()
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
        return digest.hexdigest()


def signature(native, root):
    # A cache hit must not skip an updater's temporary non-executable phase.
    # The content hash alone cannot see chmod() during package replacement.
    if not os.access(native, os.X_OK):
        raise PermissionError(errno.EACCES, "native executable is unavailable")
    return {
        "schema": SCHEMA,
        "native_sha256": sha256(native),
        "hooks": {name: sha256(root / name) for name in
                  ("live.cjs", "capture.cjs", "compatibility.cjs", "compatibility.py")},
    }


def run_check(native, arguments, environment, cwd):
    process = subprocess.Popen(
        [str(native), *arguments], env=environment, cwd=cwd,
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL, start_new_session=True,
    )
    try:
        return process.wait(timeout=25)
    finally:
        try:
            os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            process.wait(timeout=3)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()


def validate(native, root):
    class Sink(BaseHTTPRequestHandler):
        dispatches = 0

        def do_POST(self):
            type(self).dispatches += 1
            self.send_response(400)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(b'{"type":"error","error":{"type":"invalid_request_error","message":"Compatibility check blocked dispatch"}}')

        def log_message(self, *args):
            pass

    # A bypass of either hook can reach only this local sink, using fake auth.
    # --bare avoids hooks, discovery, keychain reads and OAuth. Do not copy the
    # caller's credentials, custom endpoints, preload options or replacement args.
    server = ThreadingHTTPServer(("127.0.0.1", 0), Sink)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory(prefix="claude-compat-") as work:
            work = Path(work)
            env = {key: os.environ[key] for key in ("HOME", "PATH", "LANG", "TMPDIR") if key in os.environ}
            env.update({
                "ANTHROPIC_API_KEY": "compatibility-synthetic-key",
                "ANTHROPIC_BASE_URL": "http://127.0.0.1:" + str(server.server_port),
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
                "DISABLE_AUTOUPDATER": "1",
            })
            arguments = [
                "--bare", "--print", "--no-session-persistence", "--tools", "",
                "--setting-sources", "", "--strict-mcp-config",
                "--mcp-config", '{"mcpServers":{}}',
                "--settings", '{"disableAllHooks":true}',
                "--system-prompt", SOURCE, "USER_ORIGINAL_COMPAT_20261118",
            ]
            captured = work / "capture.json"
            capture_env = {**env, "BUN_OPTIONS": shlex.join(["--preload=" + str(root / "capture.cjs")]),
                           "MULPEX_REPLACE_CAPTURE": str(captured)}
            code = run_check(native, arguments, capture_env, work)
            if code != 86:
                raise CompatibilityFailure(f"capture check exited {code}; expected 86")
            if not captured.is_file():
                raise CompatibilityFailure("capture check produced no witness file")
            value = json.loads(captured.read_text())
            text = value if isinstance(value, str) else "\n".join(
                x.get("text", "") for x in value if isinstance(x, dict) and x.get("type") == "text")
            if SOURCE not in text or Sink.dispatches:
                raise CompatibilityFailure("capture witness or blocked-dispatch check failed")
            for name, pairs, expected in (("replace", PAIRS, REPLACED), ("no-match", [("ABSENT_COMPAT", "other")], SOURCE)):
                output = work / name
                live_env = {
                    **env,
                    "BUN_OPTIONS": shlex.join(["--preload=" + str(root / "compatibility.cjs"),
                                               "--preload=" + str(root / "live.cjs")]),
                    "MULPEX_REPLACE_RULES": json.dumps(pairs, ensure_ascii=False),
                    "MULPEX_REPLACE_CHECK_EXPECTED": expected,
                    "MULPEX_REPLACE_CHECK_OUTPUT": str(output),
                }
                code = run_check(native, arguments, live_env, work)
                if code != 87:
                    raise CompatibilityFailure(f"{name} check exited {code}; expected 87")
                if not output.is_file():
                    raise CompatibilityFailure(f"{name} check produced no witness file")
                if Sink.dispatches:
                    raise CompatibilityFailure(f"{name} check reached the blocked-dispatch sink")
        return True
    finally:
        server.shutdown()
        server.server_close()


def ensure_compatible(native, root, observed=None, state=None):
    """Return true only for the exact checked executable and hook contents."""
    root = Path(root)
    state = Path(state) if state else root / "compatibility.json"
    try:
        state.parent.mkdir(parents=True, exist_ok=True)
        # Parallel Mulpex launches share one check and one atomic approval.
        with (state.parent / (state.name + ".lock")).open("a") as lock:
            os.chmod(lock.name, 0o600)
            fcntl.flock(lock, fcntl.LOCK_EX)
            for attempt in range(len(RETRY_DELAYS) + 1):
                try:
                    # Read AFTER acquiring the lock: a queued launch may have
                    # waited while npm replaced the executable. Re-read after
                    # each retry rather than certifying the launcher's old hash.
                    wanted = signature(native, root)
                    if observed is not None and wanted["native_sha256"] != observed:
                        raise CompatibilityFailure("executable differs from the supplied fingerprint")
                    cached = False
                    try:
                        cached = json.loads(state.read_text()) == wanted
                    except (OSError, ValueError, TypeError):
                        pass
                    if not cached:
                        try:
                            valid = validate(native, root)
                        except (CompatibilityFailure, subprocess.SubprocessError):
                            if signature(native, root) != wanted:
                                raise UpdateInProgress("executable or hooks changed during validation") from None
                            raise
                        if not valid:
                            if signature(native, root) != wanted:
                                raise UpdateInProgress("executable or hooks changed during validation")
                            raise CompatibilityFailure("synthetic compatibility checks failed")
                    # Also recheck a cache hit: the package can change while
                    # the approval file is being read.
                    if signature(native, root) != wanted:
                        raise UpdateInProgress("executable or hooks changed during validation")
                    if cached:
                        return True
                    with tempfile.NamedTemporaryFile(mode="w", prefix=state.name + ".",
                                                     dir=state.parent, delete=False) as output:
                        temporary = Path(output.name)
                        try:
                            json.dump(wanted, output, indent=2)
                            output.write("\n")
                            output.close()
                            os.replace(temporary, state)
                        finally:
                            temporary.unlink(missing_ok=True)
                    return True
                except (UpdateInProgress, OSError) as error:
                    if isinstance(error, OSError) and error.errno not in TRANSIENT_ERRNOS:
                        raise
                    if attempt == len(RETRY_DELAYS):
                        raise
                    if attempt == 0:
                        print("Mulpex replacements: executable update in progress; retrying compatibility checks…", file=sys.stderr)
                    time.sleep(RETRY_DELAYS[attempt])
    except (CompatibilityFailure, OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError) as error:
        if isinstance(error, CompatibilityFailure):
            reason = str(error)
        elif isinstance(error, OSError):
            reason = f"filesystem/process error (errno {error.errno})"
        elif isinstance(error, subprocess.TimeoutExpired):
            reason = "synthetic check timed out after 25 seconds"
        else:
            reason = f"invalid compatibility data ({type(error).__name__})"
        print("Mulpex replacements: compatibility check failed: " + reason, file=sys.stderr)
        return False
