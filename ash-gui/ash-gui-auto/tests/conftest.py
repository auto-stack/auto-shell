"""Pytest fixtures for ash-gui ACE/AV MCP tests.

Launches `auto run -r av` as a subprocess, waits for the AutoUI MCP server
(localhost:9247) to come up, and tears it down after tests.

Environment variables:
    AUTO_BIN      Path to the `auto` binary (defaults to the installed AutoMan executable)
    AUTOUI_MCP_PORT  MCP port (default: 9247, forwarded to desktop_mcp.McpClient)
    AUTO_RUN_TIMEOUT  Seconds to wait for MCP server startup (default: 30)
"""

import os
import shutil
import subprocess
import sys
import time
from contextlib import nullcontext
from pathlib import Path

import pytest

# Make desktop_mcp importable whether run from tests/ or project root.
THIS_DIR = Path(__file__).resolve().parent
if str(THIS_DIR) not in sys.path:
    sys.path.insert(0, str(THIS_DIR))

from desktop_mcp import McpClient, wait_for_server  # noqa: E402

# ── binary resolution ───────────────────────────────────────────────────

AUTO_BIN = os.environ.get("AUTO_BIN") or shutil.which("auto")

# ash-gui-auto project root (pac.at lives here).
PROJECT_ROOT = Path(__file__).resolve().parents[1]


def _pick_free_port() -> str:
    """Plan 065: ephemeral MCP port per session.

    Consecutive pytest rounds sharing fixed 9247 hit two bind flake classes:
    orphans from a killed tree still holding the port, and TIME_WAIT
    accumulation after many short-lived HTTP connections — either makes the
    next VM's listener bind fail SILENTLY (mcp_server just eprintln+return,
    the app keeps running headless) and the session skips on startup timeout.
    A per-session free port removes the shared-resource contention entirely.
    Pin the old behavior with AUTOUI_MCP_PORT=<port>.
    """
    import socket

    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return str(s.getsockname()[1])


MCP_PORT = os.environ.get("AUTOUI_MCP_PORT") or _pick_free_port()
STARTUP_TIMEOUT = int(os.environ.get("AUTO_RUN_TIMEOUT", "30"))


@pytest.fixture(scope="session")
def av_process():
    """Start `auto run -r av` as a subprocess (session-scoped).

    Yields the subprocess.Popen handle. Kills it after the session.
    Skips the session if the binary is missing.
    """
    if AUTO_BIN is None:
        pytest.skip("AutoMan executable not found; install the SDK or set AUTO_BIN")
    auto_bin = Path(AUTO_BIN).resolve()
    if not auto_bin.is_file():
        pytest.fail(f"AUTO_BIN executable not found: {auto_bin}")

    print("[startup] launching:", auto_bin, "cwd=" + str(PROJECT_ROOT))
    # Keep the existing ASH_TEST_VM_LOG variable for AV startup logs, including
    # crash triage (default: DEVNULL, as before).
    vm_log = os.environ.get("ASH_TEST_VM_LOG")
    # Plan 065: child env — ephemeral port (see _pick_free_port). NOTE: the
    # MCP heartbeat must stay ON for tests: it is the only thing cycling
    # update()→bounds collection on an idle app, so the styled VTree the
    # vtree/action tools address would stay None without it (verified:
    # AUTOUI_MCP_DISABLE=1 → "Could not find PromptBar input vnode"). The
    # heartbeat's periodic view rebuild is documented (renderer.rs, 2026-08-22)
    # to trigger a silent process exit on large Code blocks — engine-side
    # debt; if that flake resurfaces, fix it in auto-lang, not here.
    child_env = os.environ.copy()
    child_env["AUTOUI_MCP_PORT"] = MCP_PORT
    output = open(vm_log, "w", encoding="utf-8") if vm_log else nullcontext(subprocess.DEVNULL)
    with output as stdout:
        proc = subprocess.Popen(
            [str(auto_bin), "run", "-r", "av"],
            cwd=PROJECT_ROOT,
            stdout=stdout,
            stderr=subprocess.STDOUT if vm_log else subprocess.DEVNULL,
            env=child_env,
        )
    try:
        yield proc
    finally:
        # Plan 065: surface the VM's exit code at teardown — a mid-run death
        # (heartbeat silent-exit class) shows up as a non-None poll here long
        # before tests time out on ConnectionError.
        exit_code = proc.poll()
        if exit_code is not None:
            print(f"\n[teardown] WARNING: AV already exited, code={exit_code}")
        print("\n[teardown] stopping AV process")
        _kill(proc)


def _kill(proc: subprocess.Popen):
    """Kill the process and its children (auto spawns iced windows).

    Plan 063: plain proc.kill() leaves the spawned window child alive on
    Windows — the orphan keeps holding the MCP port (9247), and the NEXT
    session's app then fails to bind and exits silently (the intermittent
    "MCP connection refused" flake across consecutive pytest runs).
    taskkill /T kills the whole tree.
    """
    if sys.platform == "win32":
        subprocess.run(
            ["taskkill", "/PID", str(proc.pid), "/T", "/F"],
            capture_output=True,
        )
    try:
        proc.kill()
    except (ProcessLookupError, OSError):
        pass
    proc.wait(timeout=5)


@pytest.fixture(scope="session")
def mcp(av_process):
    """Wait for the MCP server to come up, return a connected McpClient.

    The launched AV subprocess must expose MCP within STARTUP_TIMEOUT seconds.
    """
    url = f"http://127.0.0.1:{MCP_PORT}/mcp"
    print(f"[startup] waiting for MCP server on port {MCP_PORT}...")
    if not wait_for_server(url, timeout=STARTUP_TIMEOUT):
        # Plan 065: distinguish "bind failed, AV alive but headless" from
        # "VM process already exited" — the exit code is the main free signal
        # for the intermittent mid-run silent-exit flake (renderer.rs notes a
        # heartbeat-triggered exit(0) class; pin it down before assuming).
        pytest.fail(
            f"AV MCP server did not start within {STARTUP_TIMEOUT}s "
            f"(process exit={av_process.poll()!r}). Binary: {AUTO_BIN}"
        )
    print("[startup] MCP server ready")

    client = McpClient(url=url)

    # Wait for the UI to render its first frame (iced needs a few seconds).
    # Poll snapshot until it contains a known marker or aura_/vnode_ ids.
    # Plan 057: also wait for the sidebar ("Commands" heading) — Init's boot
    # data populates it a few frames after the first paint; tests like APP-07
    # snapshot immediately and raced the sidebar under system load.
    print("[startup] waiting for UI to render...")
    rendered = False
    for i in range(30):
        time.sleep(2)
        try:
            snap = client.snapshot()
            if "Commands" in snap or ("aura_" in snap or "vnode_" in snap or "ash" in snap):
                print(f"[startup] UI rendered after {(i + 1) * 2}s")
                rendered = True
                break
        except Exception:
            pass
    if not rendered:
        print("[startup] WARNING: UI may not have rendered; running tests anyway...")

    # Second gate: the sidebar must be populated before sidebar-sensitive
    # tests run (APP-07/TS-*). Retry up to 20s, then proceed regardless.
    for i in range(10):
        try:
            if "Commands" in client.snapshot():
                if i > 0:
                    print(f"[startup] sidebar ready after {(i + 1) * 2}s extra")
                break
        except Exception:
            pass
        time.sleep(2)

    return client


# ── pytest configuration ────────────────────────────────────────────────

def pytest_configure(config):
    """Register custom markers."""
    config.addinivalue_line(
        "markers", "xfail_vm: expected to fail on vm mode (M2/M1 not done yet)"
    )
