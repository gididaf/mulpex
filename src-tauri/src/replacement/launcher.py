"""Private, per-launch --replace adapter shipped by Mulpex. No shell entry edits."""
import errno
import json
import os
from pathlib import Path
import runpy
import shlex
import subprocess
import sys
import tempfile
import time

MAGIC = (b"\x7fELF", b"\xfe\xed\xfa\xce", b"\xce\xfa\xed\xfe",
         b"\xfe\xed\xfa\xcf", b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe",
         b"\xbe\xba\xfe\xca", b"\xca\xfe\xba\xbf", b"\xbf\xba\xfe\xca")
ROOT = Path(__file__).resolve().parent


def parse_replacements(arguments):
    forwarded, pairs = [], []
    index = 0
    while index < len(arguments):
        argument = arguments[index]
        if argument == "--":
            forwarded.extend(arguments[index:])
            break
        if argument != "--replace":
            forwarded.append(argument)
            index += 1
            continue
        if index + 2 >= len(arguments):
            raise ValueError("--replace requires OLD and NEW")
        old, new = arguments[index + 1:index + 3]
        if not old:
            raise ValueError("--replace OLD must not be empty")
        pairs.append((old, new))
        index += 3
    return forwarded, pairs


def native_candidate(path):
    try:
        path = Path(path).resolve()
        with path.open("rb") as stream:
            if stream.read(4) in MAGIC:
                return path
    except OSError:
        pass
    return None


def find_native(entry, search_path):
    """Handle native installs and npm bins, including the old personal wrapper.

    Never execute a shell/Python wrapper to discover its target. npm's node
    and claude bins can both be symlinks to wrappers, so also check the package
    executable beside each PATH bin directory. No host-specific Node version.
    """
    entry = Path(entry)
    resolved = entry.resolve()
    with resolved.open("rb") as stream:
        prefix = stream.read(4)
    if prefix in MAGIC:
        return resolved
    # A selected native install that is disappearing or half-written must be
    # retried, rather than silently falling back to some other installed CLI.
    if not prefix.startswith(b"#!"):
        raise OSError(errno.ENOEXEC, "Claude executable is being replaced or is not a native build")
    bins = [entry.parent, *(Path(p) for p in search_path.split(os.pathsep) if p)]
    candidates = [resolved.parent / "bin/claude.exe"]
    for directory in bins:
        candidates.extend((
            directory / "claude",
            directory.parent / "lib/node_modules/@anthropic-ai/claude-code/bin/claude.exe",
            directory.parent / "node_modules/@anthropic-ai/claude-code/bin/claude.exe",
        ))
    for candidate in candidates:
        native = native_candidate(candidate)
        if native:
            return native
    raise FileNotFoundError(errno.ENOENT, "native Claude Code executable not found")


def clean_environment(source):
    env = {key: value for key, value in source.items()
           if not key.startswith(("MULPEX_REPLACE_", "CLAUDE_SYSTEM_"))}
    # Remove inherited hooks from either adapter without touching other Bun
    # options. The PID gate in live.cjs also protects plain nested launches.
    legacy = str(Path.home() / ".local/lib/claude-system/live.cjs")
    options = shlex.split(env.get("BUN_OPTIONS", ""))
    cleaned = []
    index = 0
    def ours(path):
        return path == legacy or (Path(path).name == "live.cjs"
                                 and "system-replace" in Path(path).parts)
    while index < len(options):
        option = options[index]
        if option.startswith("--preload=") and ours(option[len("--preload="):]):
            index += 1
        elif option == "--preload" and index + 1 < len(options) and ours(options[index + 1]):
            index += 2
        else:
            cleaned.append(option)
            index += 1
    if cleaned:
        env["BUN_OPTIONS"] = shlex.join(cleaned)
    else:
        env.pop("BUN_OPTIONS", None)
    return env


def main():
    if len(sys.argv) < 2:
        print("Mulpex replacements: missing Claude executable", file=sys.stderr)
        return 2
    try:
        arguments, pairs = parse_replacements(sys.argv[2:])
        env = clean_environment(os.environ)
    except ValueError as error:
        print("Mulpex replacements: " + str(error), file=sys.stderr)
        return 2
    if not pairs:
        os.execve(sys.argv[1], [sys.argv[1], *arguments], env)

    verifier = runpy.run_path(str(ROOT / "compatibility.py"))
    options = shlex.split(env.get("BUN_OPTIONS", ""))
    for attempt in range(len(verifier["RETRY_DELAYS"]) + 1):
        try:
            native = find_native(sys.argv[1], env.get("PATH", ""))
            if not verifier["ensure_compatible"](native, ROOT, state=ROOT / "compatibility.json"):
                print("Mulpex replacements: launch blocked. Update Mulpex for the latest adapter, or check System Text Replacements → Test.", file=sys.stderr)
                return 1
            live_env = {**env, "BUN_OPTIONS": shlex.join([*options, "--preload=" + str(ROOT / "live.cjs")])}
            with tempfile.TemporaryDirectory(prefix="mulpex-replace-probe-") as work:
                probe = Path(work) / "loaded"
                result = subprocess.run([str(native), "--version"],
                                        env={**live_env, "MULPEX_REPLACE_PROBE": str(probe)},
                                        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                        stderr=subprocess.DEVNULL, timeout=15)
                if result.returncode != 0 or not probe.is_file():
                    print("Mulpex replacements: hook did not load; launch blocked", file=sys.stderr)
                    return 1
            live_env["MULPEX_REPLACE_RULES"] = json.dumps(pairs, ensure_ascii=False)
            live_env["MULPEX_REPLACE_PID"] = str(os.getpid())
            # exec preserves the PTY, signals, stdin, hub identity and task argv.
            os.execve(str(native), [str(native), *arguments], live_env)
        except OSError as error:
            if error.errno not in verifier["TRANSIENT_ERRNOS"] or attempt == len(verifier["RETRY_DELAYS"]):
                print(f"Mulpex replacements: native startup failed (errno {error.errno}); launch blocked. Check the native Claude Code installation.", file=sys.stderr)
                return 1
            if attempt == 0:
                print("Mulpex replacements: native startup temporarily unavailable; retrying…", file=sys.stderr)
            time.sleep(verifier["RETRY_DELAYS"][attempt])
        except subprocess.TimeoutExpired:
            print("Mulpex replacements: startup probe failed; launch blocked", file=sys.stderr)
            return 1


if __name__ == "__main__":
    raise SystemExit(main())
