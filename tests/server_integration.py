"""Run the real ChunkLoader/trim scenario in a disposable Pumpkin world."""
import argparse
import json
import queue
import re
import shutil
import subprocess
import tempfile
import threading
import time
from pathlib import Path


CONFIG = '''seed = "12345"
allow_nether = false
allow_end = false

[networking.java]
address = "127.0.0.1:{port}"
online_mode = false
view_distance = 2
simulation_distance = 2

[networking.bedrock]
enabled = false

[commands]
use_tty = false

[plugins]
enabled = true
ask_permission_confirmation = false
allow_unsigned = true

[telemetry]
enabled = false

[update_checker]
enabled = false
'''


class Server:
    def __init__(self, executable, directory, transcript):
        self.transcript = transcript
        self.lines = []
        self.queue = queue.Queue()
        self.process = subprocess.Popen(
            [str(executable)], cwd=directory, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, encoding="utf-8", errors="replace",
        )
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()
        try:
            self.wait("Server is now running", timeout=120)
            if not any("Loaded chunkloader" in line for line in self.lines):
                raise AssertionError("ChunkLoader did not load")
            if not any("Loaded trim-fixture" in line for line in self.lines):
                raise AssertionError("Test fixture did not load")
        except BaseException:
            # The caller never receives this instance, so stop the child here.
            # Cleanup errors must not hide the original startup failure.
            self.abandon()
            raise

    def abandon(self):
        try:
            self.stop()
        except BaseException as error:
            self.transcript.write(f"[runner] cleanup after startup failure: {error!r}\n")
        finally:
            if self.process.poll() is None:
                self.process.kill()
                self.process.wait()

    def read(self):
        for line in self.process.stdout:
            line = re.sub(r"\x1b\[[0-9;]*m", "", line).rstrip()
            self.lines.append(line)
            self.transcript.write(line + "\n")
            self.transcript.flush()
            self.queue.put(line)

    def wait(self, pattern, timeout=30):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.process.poll() is not None and self.queue.empty():
                raise AssertionError(f"Server exited {self.process.returncode} waiting for {pattern}")
            try:
                line = self.queue.get(timeout=min(1, max(0.01, deadline - time.monotonic())))
            except queue.Empty:
                continue
            if re.search(pattern, line):
                return line
        raise AssertionError(f"Timed out waiting for {pattern}")

    def send(self, command, expected=None, timeout=30):
        self.transcript.write("> " + command + "\n")
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()
        if expected:
            return self.wait(expected, timeout)

    def stop(self):
        if self.process.poll() is None:
            self.send("stop")
            try:
                self.process.wait(timeout=45)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
                raise AssertionError("Server hung during graceful shutdown")
        self.reader.join(timeout=5)
        if self.process.returncode != 0:
            raise AssertionError(f"Server exited with {self.process.returncode}")


def run(args):
    executable = args.server.resolve(strict=True)
    plugin = args.plugin.resolve(strict=True)
    fixture = args.fixture.resolve(strict=True)
    directory = Path(tempfile.mkdtemp(prefix="chunkloader-integration-", dir=args.work_root))
    plugins = directory / "plugins"
    plugins.mkdir()
    shutil.copy2(plugin, plugins / "chunkloader.wasm")
    shutil.copy2(fixture, plugins / "trim_fixture.wasm")
    (directory / "pumpkin.toml").write_text(CONFIG.format(port=args.port), encoding="utf-8")
    print(f"Disposable world and transcript: {directory}", flush=True)
    transcript_path = directory / "transcript.txt"
    server = None
    with transcript_path.open("w", encoding="utf-8") as transcript:
        try:
            server = Server(executable, directory, transcript)
            server.send("trimfixture seed", "TRIM_FIXTURE seeded 9")
            server.send("chunkloader center 8000 8000", "Center changed")
            server.send("chunkloader radius 16", "Radius changed")
            server.send("chunkloader limit 1", "Limited to 1")
            server.send("chunkloader trim inside", "confirm")
            server.send("chunkloader confirm", "Trim started")
            server.wait("Trim scan finished.*Retrying 9 loaded", timeout=60)
            line = server.send("trimfixture count", "TRIM_FIXTURE held generated")
            assert "generated=9" in line, line
            server.send("chunkloader pause", "Paused")
            server.stop()
            server = Server(executable, directory, transcript)
            server.send("chunkloader progress", "Trim paused")
            server.send("trimfixture hold", "TRIM_FIXTURE holding 9")
            server.send("chunkloader continue", "Continuing")
            # Let more than one 10 s retry round pass while the chunks are still loaded.
            time.sleep(15)
            line = server.send("trimfixture count", "TRIM_FIXTURE held generated")
            assert "generated=9" in line, line
            server.send("trimfixture release", "TRIM_FIXTURE released")
            server.wait("Trim finished.*Deleted: 9", timeout=180)
            line = server.send("trimfixture report", "TRIM_FIXTURE result")
            assert "deleted=9 preserved=3 unexpected=0" in line, line
            server.stop()
            # Disk survival is checked with a fresh process, before any fixture loads chunks.
            server = Server(executable, directory, transcript)
            line = server.send("trimfixture report", "TRIM_FIXTURE result")
            assert "deleted=9 preserved=3 unexpected=0" in line, line
            server.stop()
            server = None
        finally:
            if server:
                server.stop()
    lines = transcript_path.read_text(encoding="utf-8")
    assert not re.search(r"(?i)(panicked at|stack overflow|wasm trap|failed to load plugin)", lines), "Server/plugin failure in transcript"
    result = {"passed": True, "scenario": "loaded chunks retried across pause and restart; unselected chunks kept; disk survival after restart", "preserved": 3, "deleted": 9, "transcript": str(transcript_path)}
    (directory / "result.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
    print(json.dumps(result), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", required=True, type=Path)
    parser.add_argument("--plugin", required=True, type=Path)
    parser.add_argument("--fixture", required=True, type=Path)
    parser.add_argument("--work-root", type=Path)
    parser.add_argument("--port", type=int, default=25603)
    run(parser.parse_args())
