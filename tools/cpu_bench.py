#!/usr/bin/env python3
"""Measure a TUI binary's CPU use and redraws in a real PTY against a seeded Core.

Seeds a scratch NEXUS10_HOME (refusing ~/.nexus*) with tools/bench_seed.py plus
ten projects and ~1,500 sessions, starts a Core on an unused port with the mock
provider (NEXUS10_DEV=1), then runs each given TUI binary at 200x60 in a PTY,
with reduced motion off, through four scenarios:

  a  idle, a session open, nothing running
  b  new-session page, nothing running
  c  new-session page while a session in another project streams
  d  a visible session streaming

Each run warms up 10 s and measures 60 s: process CPU time (user + system, from
proc_pid_rusage) / wall time, plus frames (synchronized-update markers) and
bytes drawn to the PTY. Three runs per binary and scenario by default, reported
as median and min..max spread. Binaries are measured interleaved, one fresh TUI
process per run, and the system load average is recorded with each run.

  tools/cpu_bench.py --bin before=/tmp/tui-bench/nexus-tui-before \
                     --bin after=/tmp/tui-bench/nexus-tui-after22 \
                     [--root /tmp/tui-bench-cpu] [--runs 3] [--warm 10]
                     [--measure 60] [--scenarios a,b,c,d] [--reseed] [--json out]

Scratch Core settings come from the environment: NEXUS_CMD (default
`uv run nexus`, run from nexus-core) and NEXUS_PY (default `uv run python`).
The core directory is $NEXUS_CORE_DIR or ../../nexus-core beside this script.
Never touches the running user's Core or TUI; every process it starts is stopped.
"""
from __future__ import annotations

import argparse
import ctypes
import fcntl
import json
import os
import pty
import select
import signal
import socket
import struct
import subprocess
import sys
import termios
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path
from statistics import median

HERE = Path(__file__).resolve().parent
TUI_DIR = HERE.parent
CORE_DIR = Path(os.environ.get("NEXUS_CORE_DIR", TUI_DIR.parent / "nexus-core")).resolve()
CMD = os.environ.get("NEXUS_CMD", "uv run nexus").split()
PY = os.environ.get("NEXUS_PY", "uv run python").split()


def seed_extra(home: Path) -> dict:
    """Run inside Core's uv environment with NEXUS10_HOME set."""
    from nexus.store import Store

    st = Store()
    ws = home.parent / "ws"
    ws.mkdir(exist_ok=True)
    result = {"projects": 0, "sessions": 0}
    live_dir = ws / "live"
    live_dir.mkdir(exist_ok=True)
    live, _ = st.project_for_path(str(live_dir), "live")
    result["live_project"] = live.id
    projects = []
    for p in range(9):
        path = ws / f"proj-{p}"
        path.mkdir(exist_ok=True)
        project, _ = st.project_for_path(str(path), f"proj-{p}")
        projects.append(project)
        result["projects"] += 1
    bench = None
    for project in st.projects() if hasattr(st, "projects") else []:
        if getattr(project, "name", "") == "bench":
            bench = project
            break
    if bench is None:
        bench, _ = st.project_for_path(str(ws), "bench")
    projects.insert(0, bench)
    n = 0
    for p_index, project in enumerate(projects):
        for j in range(150):
            st.create_session(project, title=f"Task {p_index}-{j:03d}: seeded session", agent="build",
                              model="codex/gpt-6.1-terra")
            n += 1
    result["sessions"] = n
    st.db.commit()
    st.db.execute("update project set updated = ? where id = ?", (time.time(), live.id))
    st.db.commit()
    return result


def free_port() -> int:
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def write_config(home: Path) -> None:
    # Onboarded, reduced motion off (the default, stated explicitly).
    (home / "config.toml").write_text("[ui]\nonboarded = true\nreduced_motion = false\n")
    auth = home / "auth.json"
    if not auth.exists():
        fd = os.open(auth, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w") as f:
            json.dump({"codex": {"refresh_token": "seed-placeholder", "account_id": "seed-placeholder"}}, f)


def core_cmd(home: Path, port: int, *args: str):
    env = os.environ.copy()
    env["NEXUS10_HOME"] = str(home)
    env["NEXUS_PORT"] = str(port)
    env["NEXUS10_DEV"] = "1"
    env["NEXUS_HOST"] = "127.0.0.1"
    return subprocess.run(CMD + list(args), cwd=CORE_DIR, env=env, text=True, capture_output=True)


class Core:
    def __init__(self, home: Path, port: int):
        self.home = home
        self.port = port
        self.token = ""
        self.started = False

    def start(self):
        write_config(self.home)
        r = core_cmd(self.home, self.port, "daemon", "start")
        if r.returncode != 0:
            raise RuntimeError(f"daemon start failed: {r.stderr}")
        self.started = True
        for _ in range(200):
            f = self.home / "daemon.json"
            if f.exists():
                try:
                    self.token = json.loads(f.read_text())["token"]
                    break
                except Exception:
                    pass
            time.sleep(0.1)
        if not self.token:
            raise RuntimeError("Core did not write daemon.json token")

    def stop(self):
        if self.started:
            core_cmd(self.home, self.port, "daemon", "stop")
            self.started = False

    def api(self, method: str, path: str, body=None, timeout=10):
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(
            f"http://127.0.0.1:{self.port}{path}", data=data, method=method,
            headers={"Authorization": f"Bearer {self.token}", "Content-Type": "application/json"},
        )
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                raw = resp.read()
                return resp.status, json.loads(raw) if raw else None
        except urllib.error.HTTPError as e:
            raw = e.read()
            try:
                return e.code, json.loads(raw) if raw else None
            except Exception:
                return e.code, raw.decode(errors="replace")


def seed_root(root: Path, core: Core) -> dict:
    home = root / "home"
    marker = root / "seed.json"
    if marker.exists():
        return json.loads(marker.read_text())
    if home.exists():
        subprocess.run(["rm", "-rf", str(home)], check=True)
    home.mkdir(parents=True, mode=0o700)
    ws = root / "ws"
    if ws.exists():
        subprocess.run(["rm", "-rf", str(ws)], check=True)
    ws.mkdir()
    write_config(home)
    env = os.environ.copy()
    env["NEXUS10_HOME"] = str(home)
    env["NEXUS10_DEV"] = "1"
    r = subprocess.run(PY + [str(HERE / "bench_seed.py"), "40"], cwd=CORE_DIR, env=env, text=True,
                       capture_output=True)
    if r.returncode != 0:
        raise RuntimeError(f"bench_seed failed: {r.stderr}")
    bench_seed = json.loads(r.stdout.strip().splitlines()[-1])
    r = subprocess.run([sys.executable, str(Path(__file__).resolve()), "--seed-extra"], cwd=CORE_DIR, env=env,
                       text=True, capture_output=True)
    if r.returncode != 0:
        raise RuntimeError(f"extra seed failed: {r.stderr}")
    extra = json.loads(r.stdout.strip().splitlines()[-1])
    info = {"bench": bench_seed, **extra}
    marker.write_text(json.dumps(info, indent=2))
    return info


class Streamer(threading.Thread):
    """Prompt a mock/context_pressure session at a fixed pace so every binary
    processes the same number of streamed turns in the measured interval."""

    def __init__(self, core: Core, session: str, interval: float = 0.2):
        super().__init__(daemon=True)
        self.core = core
        self.session = session
        self.interval = interval
        self.stop_event = threading.Event()
        self.accepted = 0
        self.errors = 0

    def run(self):
        next_at = time.monotonic()
        while not self.stop_event.is_set():
            wait = next_at - time.monotonic()
            if wait > 0 and self.stop_event.wait(wait):
                break
            if self.stop_event.is_set():
                break
            try:
                status, _ = self.core.api("POST", f"/api/session/{self.session}/prompt",
                                          {"text": "stream another sample"}, timeout=5)
                if status == 202:
                    self.accepted += 1
                elif status != 409:
                    self.errors += 1
            except Exception:
                self.errors += 1
            now = time.monotonic()
            next_at = max(next_at + self.interval, now)
            if next_at <= now:
                next_at = now + self.interval

    def interrupt(self):
        self.stop_event.set()
        self.join(timeout=5)
        for _ in range(100):
            try:
                status, data = self.core.api("POST", f"/api/session/{self.session}/interrupt")
                time.sleep(0.05)
                status, data = self.core.api("GET", f"/api/session/{self.session}")
                if status == 200 and isinstance(data, dict) and data.get("status") != "busy":
                    break
            except Exception:
                time.sleep(0.05)


class Tui:
    """A TUI process attached to a 200x60 PTY, counting output and frames."""

    def __init__(self, binary: str, home: Path):
        self.binary = binary
        self.home = home
        self.master = -1
        self.pid = -1
        self.proc = None
        self.lock = threading.Lock()
        self.bytes = 0
        self.frames = 0
        self.frame_marker = b"\x1b[?2026h"
        self.raw = bytearray()
        self.stop_reader = False
        self.reader = None

    def start(self, cols=200, rows=60):
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
        env = os.environ.copy()
        env["NEXUS10_HOME"] = str(self.home)
        env["NEXUS_TUI_NO_START"] = "1"
        env.pop("NEXUS10_REDUCED_MOTION", None)
        # The mock streamer finishes several turns a second; completion cues
        # would spawn audio-device threads whose CPU is host-dependent and not
        # what this benchmark measures.
        env["NEXUS_COMPLETION_SOUNDS"] = "off"
        env["TERM"] = "xterm-256color"
        env.pop("TERM_PROGRAM", None)
        tui_json = self.home / "tui.json"
        if tui_json.exists():
            tui_json.unlink()
        proc = subprocess.Popen(
            [self.binary, "--dark"], cwd=str(self.home.parent / "ws"),
            stdin=slave, stdout=slave, stderr=slave, env=env,
            close_fds=True, start_new_session=True,
        )
        os.close(slave)
        self.pid = proc.pid
        self.proc = proc
        self.master = master
        os.set_blocking(master, False)
        self.reader = threading.Thread(target=self._read_loop, daemon=True)
        self.reader.start()

    def _read_loop(self):
        tail = b""
        marker = self.frame_marker
        while not self.stop_reader:
            try:
                r, _, _ = select.select([self.master], [], [], 0.05)
            except (OSError, ValueError):
                break
            if not r:
                continue
            try:
                data = os.read(self.master, 65536)
            except (BlockingIOError, InterruptedError):
                continue
            except OSError:
                break
            if not data:
                break
            with self.lock:
                self.bytes += len(data)
                self.raw.extend(data)
                if len(self.raw) > 262144:
                    del self.raw[:131072]
                # Count markers across read boundaries.
                window = tail + data
                self.frames += window.count(marker)
                tail = window[-len(marker):]

    def snapshot(self):
        with self.lock:
            return self.bytes, self.frames

    def send(self, data: bytes):
        os.write(self.master, data)

    def wait(self, seconds: float):
        time.sleep(seconds)

    def stop(self):
        self.stop_reader = True
        if self.proc.poll() is None:
            try:
                os.killpg(self.pid, signal.SIGTERM)
            except OSError:
                pass
            try:
                self.proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(self.pid, signal.SIGKILL)
                except OSError:
                    pass
                self.proc.wait(timeout=2)
        if self.reader:
            self.reader.join(timeout=1)
        try:
            os.close(self.master)
        except OSError:
            pass


class Rusage:
    def __init__(self):
        self.lib = ctypes.CDLL("/usr/lib/libproc.dylib")
        self.lib.proc_pid_rusage.restype = ctypes.c_int
        libsys = ctypes.CDLL("/usr/lib/libSystem.B.dylib")

        class TB(ctypes.Structure):
            _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]

        tb = TB()
        libsys.mach_timebase_info(ctypes.byref(tb))
        self.numer = tb.numer
        self.denom = tb.denom

    def cpu_seconds(self, pid: int) -> float:
        buf = ctypes.create_string_buffer(4096)
        r = self.lib.proc_pid_rusage(pid, 4, ctypes.byref(buf))
        if r != 0:
            raise RuntimeError(f"proc_pid_rusage({pid}) failed: {r}")
        user, system = struct.unpack_from("<QQ", buf.raw, 16)
        return (user + system) * self.numer / self.denom / 1e9


KEYS = {
    "ctrl+n": b"\x0e",
    "ctrl+k": b"\x0b",
    "enter": b"\r",
    "alt+p": b"\x1bp",
}


def type_text(tui: Tui, text: str):
    for ch in text:
        tui.send(ch.encode())
        time.sleep(0.03)
    time.sleep(0.4)


def navigate(tui: Tui, scenario: str):
    # Let the splash finish, Core connect, and the first frame settle.
    tui.wait(3.5)
    if scenario == "a":
        tui.send(KEYS["alt+p"])
        tui.wait(0.6)
        type_text(tui, "bench")
        tui.send(KEYS["enter"])
        tui.wait(1.0)
        tui.send(KEYS["ctrl+k"])
        tui.wait(0.6)
        type_text(tui, "Bench")
        tui.send(KEYS["enter"])
        tui.wait(2.5)
    elif scenario == "b":
        tui.send(KEYS["ctrl+n"])
        tui.wait(1.0)
    elif scenario == "c":
        # Explicitly choose the bench project, then its new-session page.
        tui.send(KEYS["alt+p"])
        tui.wait(0.6)
        type_text(tui, "bench")
        tui.send(KEYS["enter"])
        tui.wait(1.0)
        tui.send(KEYS["ctrl+n"])
        tui.wait(1.0)
    elif scenario == "d":
        tui.send(KEYS["alt+p"])
        tui.wait(0.6)
        type_text(tui, "live")
        tui.send(KEYS["enter"])
        tui.wait(1.0)
        tui.send(KEYS["ctrl+k"])
        tui.wait(0.6)
        type_text(tui, "Visible")
        tui.send(KEYS["enter"])
        tui.wait(2.5)
    else:
        raise ValueError(scenario)


def run_once(binary: str, label: str, scenario: str, core: Core, home: Path, info: dict,
             warm: float, measure: float, rusage: Rusage, debug_dir: Path | None):
    streamer = None
    session = None
    tui = Tui(binary, home)
    try:
        if scenario in ("c", "d"):
            title = "Hidden Stream" if scenario == "c" else "Visible Stream"
            status, data = core.api("POST", "/api/session", {
                "project": info["live_project"], "title": title, "agent": "build",
                "model": "mock/context_pressure",
            })
            if status not in (200, 201) or not isinstance(data, dict):
                raise RuntimeError(f"could not create {title}: {status} {data}")
            session = data["id"]
        tui.start()
        navigate(tui, scenario)
        if session is not None:
            streamer = Streamer(core, session)
            streamer.start()
            time.sleep(0.5)
        tui.wait(warm)
        b0, f0 = tui.snapshot()
        p0 = streamer.accepted if streamer else 0
        c0 = rusage.cpu_seconds(tui.pid)
        t0 = time.monotonic()
        tui.wait(measure)
        t1 = time.monotonic()
        c1 = rusage.cpu_seconds(tui.pid)
        b1, f1 = tui.snapshot()
        p1 = streamer.accepted if streamer else 0
        wall = t1 - t0
        cpu = max(0.0, c1 - c0)
        load1 = os.getloadavg()[0]
        result = {
            "binary": label, "scenario": scenario,
            "cpu_pct": 100.0 * cpu / wall, "cpu_s": cpu, "wall_s": wall,
            "frames": f1 - f0, "bytes": b1 - b0,
            "load1": load1, "prompts": p1 - p0,
        }
        if debug_dir is not None:
            (debug_dir / f"{label}-{scenario}.raw").write_bytes(bytes(tui.raw))
        return result
    finally:
        if streamer:
            streamer.interrupt()
        tui.stop()
        if session is not None:
            for _ in range(50):
                status, _ = core.api("DELETE", f"/api/session/{session}")
                if status in (204, 404):
                    break
                time.sleep(0.05)


def fmt_spread(values):
    lo, hi = min(values), max(values)
    return f"{median(values):.2f}% [{lo:.2f}..{hi:.2f}]"


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--bin", action="append", required=False, help="label=path (repeatable)")
    ap.add_argument("--root", default="/tmp/tui-bench-cpu")
    ap.add_argument("--runs", type=int, default=3)
    ap.add_argument("--warm", type=float, default=10.0)
    ap.add_argument("--measure", type=float, default=60.0)
    ap.add_argument("--scenarios", default="a,b,c,d")
    ap.add_argument("--reseed", action="store_true")
    ap.add_argument("--json", default=None)
    ap.add_argument("--debug-raw", default=None, help="directory for captured pty output per run")
    ap.add_argument("--seed-extra", action="store_true", help=argparse.SUPPRESS)
    args = ap.parse_args()
    if args.seed_extra:
        home = Path(os.environ["NEXUS10_HOME"])
        print(json.dumps(seed_extra(home)))
        return
    if not args.bin:
        ap.error("at least one --bin label=path is required")
    bins = []
    for spec in args.bin:
        if "=" in spec:
            label, path = spec.split("=", 1)
        else:
            label, path = Path(spec).name, spec
        bins.append((label, str(Path(path).resolve())))
    root = Path(args.root).resolve()
    home = root / "home"
    if str(home).startswith(str(Path.home() / ".nexus")):
        sys.exit(f"cpu_bench: refusing {home}")
    root.mkdir(parents=True, exist_ok=True)
    if args.reseed:
        for p in (root / "seed.json", root / "home", root / "ws"):
            if p.exists():
                subprocess.run(["rm", "-rf", str(p)], check=True)
    port = free_port()
    core = Core(home, port)
    try:
        info = seed_root(root, core)
        core.start()
        status, _ = core.api("GET", f"/api/project/{info['live_project']}")
        if status != 200:
            raise RuntimeError(f"seeded live project missing ({status})")
        scenarios = [s.strip() for s in args.scenarios.split(",") if s.strip()]
        debug_dir = Path(args.debug_raw) if args.debug_raw else None
        if debug_dir:
            debug_dir.mkdir(parents=True, exist_ok=True)
        rusage = Rusage()
        results = []
        load_start = os.getloadavg()
        print(f"seed: {json.dumps(info)}", flush=True)
        print(f"load at start: {load_start[0]:.2f} {load_start[1]:.2f} {load_start[2]:.2f}", flush=True)
        for scenario in scenarios:
            for run in range(args.runs):
                for label, binary in bins:
                    r = run_once(binary, label, scenario, core, home, info, args.warm, args.measure,
                                 rusage, debug_dir)
                    results.append(r)
                    print(f"{scenario} {label} run {run + 1}: {r['cpu_pct']:.2f}% "
                          f"{r['frames']} frames {r['bytes']} bytes load1={r['load1']:.2f} "
                          f"prompts={r['prompts']}", flush=True)
        load_end = os.getloadavg()
        print("\nSummary (median [min..max]):", flush=True)
        print(f"{'scenario':8} {'binary':16} {'CPU %':22} {'frames':20} {'bytes':20}", flush=True)
        for scenario in scenarios:
            for label, _ in bins:
                rows = [r for r in results if r["scenario"] == scenario and r["binary"] == label]
                cpus = [r["cpu_pct"] for r in rows]
                frames = [r["frames"] for r in rows]
                by = [r["bytes"] for r in rows]
                print(f"{scenario:8} {label:16} {fmt_spread(cpus):22} "
                      f"{median(frames):.0f} [{min(frames)}..{max(frames)}] "
                      f"{median(by):.0f} [{min(by)}..{max(by)}]", flush=True)
        print(f"load at end: {load_end[0]:.2f} {load_end[1]:.2f} {load_end[2]:.2f}", flush=True)
        out = Path(args.json) if args.json else root / "results.json"
        out.write_text(json.dumps({"seed": info, "load_start": load_start, "load_end": load_end,
                                   "warm": args.warm, "measure": args.measure, "results": results}, indent=2))
        print(f"results: {out}", flush=True)
    finally:
        core.stop()


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        sys.exit(130)
