"""Offline regressions for package updates during --replace startup."""
import concurrent.futures
import contextlib
import errno
import io
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parent.parent / "src-tauri/src/replacement"
CHECK = runpy.run_path(str(ROOT / "compatibility.py"))
LAUNCHER = runpy.run_path(str(ROOT / "launcher.py"))
try:
    NATIVE = LAUNCHER["find_native"](shutil.which("claude") or "claude", os.environ.get("PATH", ""))
except OSError:
    NATIVE = None


class UpdateTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="claude-update-tests-")
        self.addCleanup(temporary.cleanup)
        self.work = Path(temporary.name)
        self.root = self.work / "lib"
        shutil.copytree(ROOT, self.root)
        self.native = self.work / "native"
        self.native.write_bytes(b"old binary")
        self.native.chmod(0o700)
        self.state = self.work / "state/compatibility.json"
        self.globals = CHECK["ensure_compatible"].__globals__
        self.output = io.StringIO()
        self.addCleanup(patch.stopall)
        patch.dict(self.globals, RETRY_DELAYS=(0, 0, 0, 0, 0)).start()
        self.redirect = contextlib.redirect_stderr(self.output)
        self.redirect.__enter__()
        self.addCleanup(self.redirect.__exit__, None, None, None)

    def ensure(self, observed=None):
        return CHECK["ensure_compatible"](self.native, self.root, observed, self.state)

    def test_permission_denied_during_check_recovers(self):
        with patch.dict(self.globals, validate=unittest.mock.Mock(
                side_effect=[PermissionError(errno.EACCES, "synthetic"), True])):
            self.assertTrue(self.ensure())
        self.assertIn("retrying", self.output.getvalue())

    def test_missing_and_busy_binary_recovers(self):
        for code in (errno.ENOENT, errno.ETXTBSY, errno.ENOEXEC, errno.ESTALE):
            self.state.unlink(missing_ok=True)
            with patch.dict(self.globals, validate=unittest.mock.Mock(
                    side_effect=[OSError(code, "synthetic"), True])):
                self.assertTrue(self.ensure())

    def test_read_error_before_first_hash_recovers(self):
        original = self.globals["signature"]
        calls = []
        def signature(*args):
            calls.append(True)
            if len(calls) == 1:
                raise FileNotFoundError(errno.ENOENT, "updater removed binary")
            return original(*args)
        with patch.dict(self.globals, signature=signature, validate=lambda *_: True):
            self.assertTrue(self.ensure())

    def test_binary_replaced_during_success_is_revalidated(self):
        calls = []
        def validate(*_):
            calls.append(self.native.read_bytes())
            if len(calls) == 1:
                self.native.write_bytes(b"new binary")
            return True
        with patch.dict(self.globals, validate=validate):
            self.assertTrue(self.ensure())
        self.assertEqual(calls, [b"old binary", b"new binary"])
        self.assertEqual(json.loads(self.state.read_text()), CHECK["signature"](self.native, self.root))

    def test_binary_replaced_during_failed_check_is_revalidated(self):
        calls = []
        def validate(*_):
            calls.append(True)
            if len(calls) == 1:
                self.native.write_bytes(b"new binary")
                raise CHECK["CompatibilityFailure"]("capture check exited 1; expected 86")
            return True
        with patch.dict(self.globals, validate=validate):
            self.assertTrue(self.ensure())
        self.assertEqual(len(calls), 2)

    def test_stable_incompatible_binary_does_not_retry_or_approve(self):
        validate = unittest.mock.Mock(side_effect=CHECK["CompatibilityFailure"]("replace check exited 1; expected 87"))
        with patch.dict(self.globals, validate=validate):
            self.assertFalse(self.ensure())
        self.assertEqual(validate.call_count, 1)
        self.assertFalse(self.state.exists())
        self.assertIn("replace check exited 1", self.output.getvalue())
        self.assertNotIn("retrying", self.output.getvalue())

    def test_persistent_permission_failure_stops_after_six_attempts(self):
        validate = unittest.mock.Mock(side_effect=PermissionError(errno.EACCES, "do-not-print"))
        with patch.dict(self.globals, validate=validate):
            self.assertFalse(self.ensure())
        self.assertEqual(validate.call_count, 6)
        self.assertFalse(self.state.exists())
        self.assertIn("errno 13", self.output.getvalue())
        self.assertNotIn("do-not-print", self.output.getvalue())

    def test_nontransient_filesystem_error_does_not_retry(self):
        validate = unittest.mock.Mock(side_effect=OSError(errno.ENOSPC, "private path"))
        with patch.dict(self.globals, validate=validate):
            self.assertFalse(self.ensure())
        self.assertEqual(validate.call_count, 1)

    def test_wrong_supplied_hash_is_never_approved(self):
        validate = unittest.mock.Mock()
        with patch.dict(self.globals, validate=validate):
            self.assertFalse(self.ensure("wrong"))
        validate.assert_not_called()

    def test_parallel_launches_share_one_validation(self):
        calls = []
        def validate(*_):
            calls.append(True)
            time.sleep(0.02)
            return True
        with patch.dict(self.globals, validate=validate), concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
            self.assertEqual(list(pool.map(lambda _: self.ensure(), range(4))), [True] * 4)
        self.assertEqual(len(calls), 1)
        self.assertEqual(self.state.stat().st_mode & 0o777, 0o600)
        self.assertEqual((self.state.parent / "compatibility.json.lock").stat().st_mode & 0o777, 0o600)

    def test_hash_is_read_after_waiting_for_another_launch(self):
        import fcntl
        self.state.parent.mkdir()
        with (self.state.parent / "compatibility.json.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            with concurrent.futures.ThreadPoolExecutor() as pool:
                with patch.dict(self.globals, validate=lambda *_: True):
                    future = pool.submit(self.ensure)
                    self.native.write_bytes(b"updated while queued")
                    fcntl.flock(lock, fcntl.LOCK_UN)
                    self.assertTrue(future.result(timeout=3))
        self.assertEqual(json.loads(self.state.read_text()), CHECK["signature"](self.native, self.root))

    def test_failed_revalidation_preserves_previous_approval(self):
        with patch.dict(self.globals, validate=lambda *_: True):
            self.assertTrue(self.ensure())
        previous = self.state.read_bytes()
        (self.root / "live.cjs").write_text("broken hook")
        with patch.dict(self.globals, validate=lambda *_: False):
            self.assertFalse(self.ensure())
        self.assertEqual(self.state.read_bytes(), previous)

    def test_cache_hit_waits_for_executable_permission(self):
        with patch.dict(self.globals, validate=lambda *_: True):
            self.assertTrue(self.ensure())
        self.native.chmod(0o600)
        original = self.globals["signature"]
        calls = []
        def signature(*args):
            calls.append(True)
            if len(calls) == 2:
                self.native.chmod(0o700)
            return original(*args)
        with patch.dict(self.globals, signature=signature,
                        validate=lambda *_: self.fail("valid cached binary was revalidated")):
            self.assertTrue(self.ensure())
        self.assertIn("retrying", self.output.getvalue())

    def test_timeout_reports_reason_without_private_command(self):
        with patch.dict(self.globals, validate=unittest.mock.Mock(
                side_effect=subprocess.TimeoutExpired(["private-command"], 25))):
            self.assertFalse(self.ensure())
        self.assertIn("timed out", self.output.getvalue())
        self.assertNotIn("private-command", self.output.getvalue())



@unittest.skipUnless(NATIVE, "native Claude Code is not installed")
class NativeTests(unittest.TestCase):
    def test_real_native_capture_replacement_and_no_match(self):
        with tempfile.TemporaryDirectory() as work:
            state = Path(work) / "approval.json"
            self.assertTrue(CHECK["ensure_compatible"](NATIVE, ROOT, state=state))
            with patch.dict(CHECK["ensure_compatible"].__globals__,
                            validate=lambda *_: self.fail("cache hit reran checks")):
                self.assertTrue(CHECK["ensure_compatible"](NATIVE, ROOT, state=state))

    def test_real_native_broken_hook_remains_blocked(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work) / "lib"
            shutil.copytree(ROOT, root)
            (root / "live.cjs").write_text('"use strict";\n')
            state = Path(work) / "approval.json"
            self.assertFalse(CHECK["ensure_compatible"](NATIVE, root, state=state))
            self.assertFalse(state.exists())

    def test_actual_exec_permission_race_recovers(self):
        # Use a tiny harmless executable, leaving the installed binary alone.
        with tempfile.TemporaryDirectory() as work:
            native = Path(work) / "native"
            native.write_text("#!/bin/sh\nexit 0\n")
            native.chmod(0o600)
            state = Path(work) / "approval.json"
            restore = threading.Timer(0.3, lambda: native.chmod(0o700))
            restore.start()
            self.addCleanup(restore.join)
            def validate(*_):
                return CHECK["run_check"](native, [], {}, work) == 0
            with patch.dict(CHECK["ensure_compatible"].__globals__, validate=validate):
                self.assertTrue(CHECK["ensure_compatible"](native, ROOT, state=state))


class AdapterTests(unittest.TestCase):
    def test_discovery_retries_missing_selected_cli_without_switching_installs(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            alternative = root / "other/claude"
            alternative.parent.mkdir()
            alternative.write_bytes(b"\x7fELFfake")
            for value in (None, b"partial"):
                entry = root / "selected"
                if value is not None:
                    entry.write_bytes(value)
                with self.assertRaises(OSError):
                    LAUNCHER["find_native"](entry, str(alternative.parent))

    def test_exec_update_race_revalidates_before_retrying(self):
        from types import SimpleNamespace
        ensure = unittest.mock.Mock(return_value=True)
        verifier = {"RETRY_DELAYS": (0,), "TRANSIENT_ERRNOS": {errno.ETXTBSY}, "ensure_compatible": ensure}
        def probe(*args, **kwargs):
            Path(kwargs["env"]["MULPEX_REPLACE_PROBE"]).write_text("loaded")
            return subprocess.CompletedProcess([], 0)
        overrides = {
            "find_native": unittest.mock.Mock(return_value=Path("/synthetic/native")),
            "runpy": SimpleNamespace(run_path=lambda _: verifier),
            "time": SimpleNamespace(sleep=lambda _: None),
            "subprocess": SimpleNamespace(run=probe, DEVNULL=subprocess.DEVNULL,
                                          TimeoutExpired=subprocess.TimeoutExpired),
        }
        with patch.dict(LAUNCHER["main"].__globals__, overrides), \
                patch.object(sys, "argv", ["launcher.py", "/synthetic/claude", "--replace", "AA", "BB", "--version"]), \
                patch.object(os, "execve", side_effect=[OSError(errno.ETXTBSY, "updating"), SystemExit(0)]) as execute:
            with self.assertRaises(SystemExit) as result:
                LAUNCHER["main"]()
        self.assertEqual(result.exception.code, 0)
        self.assertEqual(ensure.call_count, 2)
        self.assertEqual(execute.call_count, 2)
        for call in execute.call_args_list:
            self.assertEqual(call.args[1], ["/synthetic/native", "--version"])
            self.assertEqual(call.args[2]["MULPEX_REPLACE_PID"], str(os.getpid()))
            self.assertEqual(call.args[2]["BUN_OPTIONS"].count("--preload="), 1)

    def test_parser_keeps_argv_literal_and_stops_at_double_dash(self):
        args, pairs = LAUNCHER["parse_replacements"]([
            "--replace", "AA", "BB", "--replace", "עברית .*", "", "--resume", "session",
            "--", "--replace", "literal", "task"])
        self.assertEqual(pairs, [("AA", "BB"), ("עברית .*", "")])
        self.assertEqual(args, ["--resume", "session", "--", "--replace", "literal", "task"])
        for bad in (["--replace"], ["--replace", "old"], ["--replace", "", "new"]):
            with self.assertRaises(ValueError):
                LAUNCHER["parse_replacements"](bad)

    def test_discovery_unwraps_npm_install_without_a_fixed_node_version(self):
        with tempfile.TemporaryDirectory() as work:
            prefix = Path(work) / "nvm/versions/node/v99.88.77"
            native = prefix / "lib/node_modules/@anthropic-ai/claude-code/bin/claude.exe"
            native.parent.mkdir(parents=True)
            native.write_bytes(b"\x7fELFfake")
            bindir = prefix / "bin"
            bindir.mkdir()
            entry = bindir / "claude"
            entry.write_text("#!/bin/sh\nexit 99\n")
            result = LAUNCHER["find_native"](entry, str(bindir))
            self.assertEqual(result, native)

    def test_discovery_follows_native_installer_symlink_each_launch(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            entry = root / "claude"
            for version in ("old", "new"):
                native = root / version
                native.write_bytes(b"\x7fELFfake")
                entry.unlink(missing_ok=True)
                entry.symlink_to(native)
                self.assertEqual(LAUNCHER["find_native"](entry, ""), native)

    def test_environment_preserves_auth_and_other_preloads(self):
        legacy = str(Path.home() / ".local/lib/claude-system/live.cjs")
        managed = "/a path/.mulpex/system-replace/old/live.cjs"
        env = {
            "CLAUDE_CODE_OAUTH_TOKEN": "synthetic-token", "MULPEX_INSTANCE_ID": "42",
            "CLAUDE_SYSTEM_LIVE_REPLACEMENTS": "old", "MULPEX_REPLACE_RULES": "old",
            "MULPEX_REPLACE_PID": "123",
            "BUN_OPTIONS": __import__("shlex").join([
                "--preload=" + legacy, "--preload", managed, "--preload=/other.cjs"]),
        }
        result = LAUNCHER["clean_environment"](env)
        self.assertEqual(result["CLAUDE_CODE_OAUTH_TOKEN"], "synthetic-token")
        self.assertEqual(result["MULPEX_INSTANCE_ID"], "42")
        self.assertEqual(result["BUN_OPTIONS"], "--preload=/other.cjs")
        self.assertNotIn("MULPEX_REPLACE_PID", result)
        self.assertNotIn("CLAUDE_SYSTEM_LIVE_REPLACEMENTS", result)


@unittest.skipUnless(NATIVE, "native Claude Code is not installed")
class LauncherTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="mulpex replacement tests ")
        self.addCleanup(temporary.cleanup)
        self.home = Path(temporary.name)
        self.root = self.home / ".mulpex/system-replace/test-bundle"
        shutil.copytree(ROOT, self.root)
        self.bin = self.home / "bin"
        self.bin.mkdir()
        self.entry = self.bin / "claude"
        self.entry.symlink_to(NATIVE)
        self.env = {
            "HOME": str(self.home), "PATH": str(self.bin) + ":" + os.environ["PATH"],
            "LANG": "C.UTF-8", "ANTHROPIC_API_KEY": "synthetic-key",
            "ANTHROPIC_BASE_URL": "http://127.0.0.1:1",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "DISABLE_AUTOUPDATER": "1",
        }

    def launch(self, *args, stdin=subprocess.DEVNULL):
        return subprocess.run([sys.executable, "-I", str(self.root / "launcher.py"), str(self.entry), *args],
                              env=self.env, cwd=self.home, stdin=stdin,
                              capture_output=True, timeout=35)

    def test_fresh_host_and_cached_launch_work_with_spaces_in_home(self):
        state = self.root / "compatibility.json"
        for attempt in range(2):
            result = self.launch("--replace", "SYNTHETIC_OLD", "SYNTHETIC_NEW", "--version")
            self.assertEqual(result.returncode, 0, result.stderr.decode())
            self.assertIn(b"Claude Code", result.stdout)
            # The real package can update during this test too. A successful
            # recovery may report its retry; any other diagnostic is a failure.
            allowed = {
                "Mulpex replacements: native startup temporarily unavailable; retrying…",
                "Mulpex replacements: executable update in progress; retrying compatibility checks…",
            }
            self.assertTrue(all(line in allowed for line in result.stderr.decode().splitlines()), result.stderr.decode())
            if attempt == 0:
                approved_at = state.stat().st_mtime_ns
            else:
                self.assertEqual(state.stat().st_mtime_ns, approved_at)

    def test_plain_launch_skips_broken_compatibility_tools(self):
        (self.root / "compatibility.py").write_text("broken syntax !")
        result = self.launch("--version")
        self.assertEqual(result.returncode, 0, result.stderr.decode())
        self.assertFalse((self.root / "compatibility.json").exists())

    def test_failed_check_preserves_stdin_without_starting_repair(self):
        (self.root / "live.cjs").write_text('"use strict";\n')
        with tempfile.TemporaryFile() as stdin:
            stdin.write(b"first Mulpex task\n")
            stdin.seek(0)
            result = self.launch("--replace", "PRIVATE_OLD", "PRIVATE_NEW", "--version", stdin=stdin)
            self.assertEqual(stdin.tell(), 0)
        self.assertEqual(result.returncode, 1)
        self.assertIn(b"replace check exited 1", result.stderr)
        self.assertIn(b"Update Mulpex", result.stderr)
        self.assertNotIn(b"PRIVATE_", result.stderr)
        self.assertNotIn(b"Codex", result.stderr)
        self.assertNotIn(b"--repair-replace", result.stderr)

    def test_legacy_wrapper_is_not_executed_or_changed(self):
        self.entry.unlink()
        original = b"#!/bin/sh\necho legacy-guard-ran >&2\nexit 99\n"
        self.entry.write_bytes(original)
        self.entry.chmod(0o700)
        # The installed native package is alongside this host's PATH bin, as
        # with an npm-installed CLI whose `claude` bin points to the old wrapper.
        target = self.bin.parent / "lib/node_modules/@anthropic-ai/claude-code/bin/claude.exe"
        target.parent.mkdir(parents=True)
        target.symlink_to(NATIVE)
        result = self.launch("--replace", "AA", "BB", "--version")
        self.assertEqual(result.returncode, 0, result.stderr.decode())
        self.assertEqual(self.entry.read_bytes(), original)
        self.assertNotIn(b"legacy-guard-ran", result.stderr)

    def test_live_hook_is_inactive_for_a_nested_plain_process(self):
        # Real native runtime: a child's inherited hook must not rewrite its
        # system field. The blocked fetch witness sees the original text.
        output = self.home / "nested-witness"
        env = dict(self.env,
                   BUN_OPTIONS=__import__("shlex").join([
                       "--preload=" + str(self.root / "compatibility.cjs"),
                       "--preload=" + str(self.root / "live.cjs")]),
                   MULPEX_REPLACE_PID=str(os.getpid()),
                   MULPEX_REPLACE_RULES=json.dumps([("AA", "BB")]),
                   MULPEX_REPLACE_CHECK_EXPECTED=CHECK["SOURCE"],
                   MULPEX_REPLACE_CHECK_OUTPUT=str(output),
                   ANTHROPIC_API_KEY="compatibility-synthetic-key")
        result = subprocess.run([
            str(NATIVE), "--bare", "--print", "--no-session-persistence", "--tools", "",
            "--setting-sources", "", "--strict-mcp-config", "--mcp-config", '{"mcpServers":{}}',
            "--settings", '{"disableAllHooks":true}', "--system-prompt", CHECK["SOURCE"],
            "USER_ORIGINAL_COMPAT_20261118"],
            env=env, cwd=self.home, stdin=subprocess.DEVNULL, capture_output=True, timeout=25)
        self.assertEqual(result.returncode, 87, result.stderr.decode())
        self.assertTrue(output.is_file())


if __name__ == "__main__":
    unittest.main(verbosity=2)
