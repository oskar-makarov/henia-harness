#!/usr/bin/env python3
"""Временный мост: python3 office_bridge.py ROOT, UTF-8 JSONL через терминал.

Запрос: {"request_id":1,"op":"read_file","path":"README.md"}.
Вход допускает HENIA_RPC: перед JSON; весь выход имеет этот префикс.
Файлы текстовые UTF-8; list_files перечисляет один уровень каталога.
run_command принимает argv, cwd и timeout (до 30 секунд), возвращает
code/stdout/stderr/truncated. process_* передают события асинхронно.
Вывод subprocess передаётся как есть: вызывающий отвечает за команды,
которые могут печатать секреты. Сам мост окружение и auth не выводит.
ROOT ограничивает пути API и cwd, но не является песочницей для CLI.
"""

import codecs
import json
import math
import os
from pathlib import Path
import queue
import re
import shutil
import signal
import stat
import subprocess
import sys
import threading
from contextlib import contextmanager


MARKER = "HENIA_RPC:"
MAX_REQUEST = 256 * 1024
MAX_FILE = 128 * 1024
MAX_OUTPUT = 1024 * 1024
MAX_WRITE = 64 * 1024
MAX_PROCESSES = 16
MAX_FILES = 1000
CHUNK = 4096
CANDIDATES = {
    "claude": "native", "codex": "native",
    "claude-agent-acp": "acp_candidate", "codex-acp": "acp_candidate",
    "gemini": "acp_candidate", "opencode": "acp_candidate",
    "goose": "acp_candidate",
}


def argv_checked(value):
    if (not isinstance(value, list) or not value or len(value) > 256
            or any(not isinstance(s, str) or "\0" in s for s in value)
            or not value[0] or sum(len(s) for s in value) > MAX_WRITE):
        raise ValueError("invalid argv")
    # Windows запускает .bat/.cmd через системный shell даже при shell=False.
    if os.name == "nt" and Path(value[0]).suffix.lower() in (".bat", ".cmd"):
        raise ValueError("use a native executable instead of a batch file")
    return value


class Child:
    def __init__(self, argv, cwd, output, input_open=True):
        options = {"start_new_session": True} if os.name != "nt" else {
            "creationflags": subprocess.CREATE_NEW_PROCESS_GROUP}
        self.proc = subprocess.Popen(
            argv_checked(argv), cwd=str(cwd), stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0,
            shell=False, **options)
        self.output = output
        self.total = 0
        self.truncated = False
        self.lock = threading.Lock()
        self.stop_lock = threading.Lock()
        self.pending = queue.Queue(maxsize=16)
        self.done = threading.Event()
        self.readers = [threading.Thread(target=self.read, args=(name, pipe),
                                        daemon=True)
                        for name, pipe in (("stdout", self.proc.stdout),
                                           ("stderr", self.proc.stderr))]
        self.writer = threading.Thread(target=self.write_loop, daemon=True)
        self.threads = self.readers + ([self.writer] if input_open else [])
        if not input_open:
            self.proc.stdin.close()
        for thread in self.threads:
            thread.start()

    def read(self, stream, pipe):
        decoder = codecs.getincrementaldecoder("utf-8")("replace")
        try:
            while True:
                data = pipe.read(CHUNK)
                if not data:
                    break
                with self.lock:
                    remaining = MAX_OUTPUT - self.total
                    accepted = data[:remaining]
                    self.total += len(accepted)
                    self.truncated |= len(accepted) < len(data)
                    text = decoder.decode(accepted)
                    if text:
                        self.output(stream, text)
            with self.lock:
                tail = decoder.decode(b"", final=True)
                if tail:
                    self.output(stream, tail)
        finally:
            pipe.close()

    def write_loop(self):
        try:
            while not self.done.is_set():
                try:
                    data = self.pending.get(timeout=0.1)
                except queue.Empty:
                    continue
                view = memoryview(data)
                while view and not self.done.is_set():
                    count = self.proc.stdin.write(view)
                    if not count:
                        return
                    view = view[count:]
        except (BrokenPipeError, OSError, ValueError):
            pass
        finally:
            self.proc.stdin.close()

    def write(self, data):
        if not isinstance(data, str) or len(data.encode("utf-8")) > MAX_WRITE:
            raise ValueError("invalid or oversized process input")
        if self.proc.poll() is not None or self.done.is_set():
            raise ValueError("process has exited")
        try:
            self.pending.put_nowait(data.encode("utf-8"))
        except queue.Full:
            raise ValueError("process input queue is full") from None

    def kill_group(self, force=False):
        if os.name == "posix":
            try:
                os.killpg(self.proc.pid, signal.SIGKILL if force else signal.SIGTERM)
            except ProcessLookupError:
                pass
        elif self.proc.poll() is None:
            if force:
                # Штатный Windows инструмент, без установки пакетов и shell.
                subprocess.run([str(Path(os.environ.get("SystemRoot", "C:/Windows"))
                                    / "System32/taskkill.exe"),
                                "/PID", str(self.proc.pid), "/T", "/F"],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                               timeout=3, check=False)
            else:
                try:
                    self.proc.send_signal(signal.CTRL_BREAK_EVENT)
                except OSError:
                    pass

    def stop(self):
        with self.stop_lock:
            self.done.set()
            self.kill_group()
            try:
                self.proc.wait(timeout=0.5)
            except subprocess.TimeoutExpired:
                pass
            # На POSIX группа может жить после завершения её лидера.
            self.kill_group(force=True)
            if self.proc.poll() is None:
                self.proc.kill()
            self.proc.wait(timeout=3)
        return self.proc.returncode

    def finish(self):
        self.proc.wait()
        self.stop()
        for thread in self.threads:
            thread.join(timeout=2)
        return self.proc.returncode


class Bridge:
    def __init__(self, root, emit):
        self.root = Path(root).resolve(strict=True)
        if not self.root.is_dir():
            raise ValueError("root must be a directory")
        self.emit = emit
        self.children = {}
        self.monitors = []
        self.lock = threading.Lock()
        self.closing = False

    def path(self, value=".", directory=False):
        if not isinstance(value, str) or not value or "\0" in value:
            raise ValueError("invalid path")
        path = (self.root / value).resolve()
        try:
            path.relative_to(self.root)
        except ValueError:
            raise ValueError("path outside root") from None
        if directory and not path.is_dir():
            raise ValueError("cwd must be an existing directory within root")
        return path

    def document_path(self, project, value, directory=False):
        project = Path(project)
        if not project.is_absolute():
            project = self.root / project
        try:
            parts = project.relative_to(self.root).parts
        except ValueError:
            raise ValueError("project outside root") from None
        current = self.root
        for part in parts:
            if part == "..":
                raise ValueError("project outside root")
            current = current / part
            if current.is_symlink() or getattr(current, "is_junction", lambda: False)():
                raise ValueError("project path must not contain links")
        base = self.path(str(project), directory=True)
        path = Path(value)
        if path.is_absolute() or "\\" in value:
            raise ValueError("document path must be project relative")
        def public(parts):
            return all(p not in ("..",) and not p.startswith(".")
                       and not p.lower().endswith((".pem", ".key", ".p12", ".pfx", ".keystore", ".jks", ".kdbx", ".ppk"))
                       and not p.lower().startswith(("id_rsa", "id_ed25519", "id_ecdsa", "id_dsa"))
                       and p.lower() not in ("credentials", "credentials.json", "secrets", "secrets.json", "secrets.yaml", "secrets.yml")
                       for p in parts)
        if not public(path.parts):
            raise ValueError("private document path")
        resolved = self.path(str(base / path), directory=directory)
        try:
            relative = resolved.relative_to(base)
        except ValueError:
            raise ValueError("document outside project") from None
        if not public(relative.parts):
            raise ValueError("private document path")
        return resolved

    def spawn(self, key, argv, cwd, output, input_open=True):
        with self.lock:
            if self.closing or key in self.children:
                raise ValueError("duplicate process id or bridge closing")
            if len(self.children) >= MAX_PROCESSES:
                raise ValueError("too many processes")
            child = Child(argv, self.path(cwd, directory=True), output, input_open)
            self.children[key] = child
        return child

    def forget(self, key, child):
        with self.lock:
            if self.children.get(key) is child:
                del self.children[key]

    def monitor(self, key, child):
        code = child.finish()
        self.forget(key, child)
        self.emit({"event": "process_exit", "id": key, "code": code,
                   "truncated": child.truncated})

    def command(self, argv, cwd=".", timeout=30):
        if (isinstance(timeout, bool) or not isinstance(timeout, (int, float))
                or not math.isfinite(timeout) or not 0 < timeout <= 30):
            raise ValueError("timeout must be between 0 and 30 seconds")
        parts = {"stdout": [], "stderr": []}
        key = object()
        child = self.spawn(key, argv, cwd, lambda stream, data: parts[stream].append(data),
                           input_open=False)
        timed_out = False
        try:
            try:
                child.proc.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                timed_out = True
            code = child.finish() if not timed_out else child.stop()
            if timed_out:
                child.finish()
            return {"code": code, "stdout": "".join(parts["stdout"]),
                    "stderr": "".join(parts["stderr"]),
                    "truncated": child.truncated, "timed_out": timed_out}
        finally:
            child.stop()
            self.forget(key, child)

    def discover(self):
        search = os.environ.get("PATH", "") + os.pathsep + str(Path.home() / ".local/bin")
        found = []
        for name, kind in CANDIDATES.items():
            executable = shutil.which(name, path=search)
            if executable is None:
                continue
            version = None
            try:
                result = self.command([executable, "--version"], timeout=2)
                # Не возвращаем произвольный вывод CLI, пути auth или stderr.
                match = re.search(r"(?<![\w.])v?(\d{1,4}\.\d{1,4}\.\d{1,6})(?![\w.])",
                                  result["stdout"][:256])
                if result["code"] == 0 and match:
                    version = match.group(1)
            except (OSError, ValueError):
                pass
            found.append({"name": name, "path": executable, "kind": kind,
                          "version": version})
        return {"root": str(self.root), "cli": found}

    def dispatch(self, request):
        op = request.get("op")
        if op == "discover":
            return self.discover()
        if op == "read_file":
            scoped = "project" in request
            path = (self.document_path(request["project"], request["path"]) if scoped
                    else self.path(request["path"]))
            if not stat.S_ISREG(path.stat().st_mode):
                raise ValueError("path must be a regular file")
            with path.open("rb") as file:
                data = file.read(MAX_FILE + 1)
            if len(data) > MAX_FILE:
                raise ValueError("file too large")
            return {"data": data.decode("utf-8"), **({"scope": 1} if scoped else {})}
        if op == "write_file":
            data = request["data"]
            if not isinstance(data, str) or len(data.encode("utf-8")) > MAX_FILE:
                raise ValueError("invalid or oversized file data")
            path = self.path(request["path"])
            if path.exists() and not stat.S_ISREG(path.stat().st_mode):
                raise ValueError("path must be a regular file")
            with path.open("wb") as file:
                file.write(data.encode("utf-8"))
            return {"written": len(data.encode("utf-8"))}
        if op == "list_files":
            scoped = "project" in request
            path = (self.document_path(request["project"], request.get("path", "."), directory=True)
                    if scoped else self.path(request.get("path", "."), directory=True))
            entries = []
            truncated = False
            with os.scandir(path) as iterator:
                for entry in iterator:
                    if len(entries) == MAX_FILES:
                        truncated = True
                        break
                    try:
                        resolved = (self.document_path(request["project"],
                                    str(Path(entry.path).relative_to(self.path(request["project"]))).replace(os.sep, "/"))
                                    if scoped else self.path(str(Path(entry.path))))
                    except (ValueError, OSError, RuntimeError):
                        continue
                    entries.append({"name": entry.name, "is_dir": resolved.is_dir()})
            return {"files": sorted(entries, key=lambda item: item["name"]),
                    "truncated": truncated, **({"scope": 1} if scoped else {})}
        if op == "run_command":
            return self.command(request["argv"], request.get("cwd", "."),
                                request.get("timeout", 30))
        if op in ("process_start", "process_write", "process_stop"):
            key = request["id"]
            if not isinstance(key, str) or not key or len(key) > 128:
                raise ValueError("id must be a nonempty string of at most 128 characters")
            if op == "process_start":
                child = self.spawn(key, request["argv"], request.get("cwd", "."),
                                   lambda stream, data: self.emit({
                                       "event": "process_output", "id": key,
                                       "stream": stream, "data": data}))
                monitor = threading.Thread(target=self.monitor, args=(key, child), daemon=True)
                self.monitors.append(monitor)
                # Не накапливаем завершённые Thread при долгой сессии.
                self.monitors = [t for t in self.monitors if t is monitor or t.is_alive()]
                monitor.start()
                return {"started": True}
            with self.lock:
                child = self.children.get(key)
            if child is None:
                raise ValueError("unknown process id")
            if op == "process_write":
                child.write(request["data"])
                return {"queued": True}
            return {"code": child.stop()}
        raise ValueError("unknown operation")

    def close(self):
        with self.lock:
            self.closing = True
            children = list(self.children.values())
        for child in children:
            child.stop()
        for thread in self.monitors:
            thread.join(timeout=5)


@contextmanager
def terminal_mode():
    if os.name != "posix" or not os.isatty(sys.stdin.fileno()):
        yield
        return
    import termios
    import tty
    fd = sys.stdin.fileno()
    saved = termios.tcgetattr(fd)
    try:
        tty.setraw(fd, termios.TCSANOW)
        yield
    finally:
        termios.tcsetattr(fd, termios.TCSANOW, saved)


def serve(root):
    output_lock = threading.Lock()

    def emit(record):
        line = (MARKER + json.dumps(record, ensure_ascii=True, allow_nan=False,
                                    separators=(",", ":")) + "\n").encode("ascii")
        with output_lock:
            sys.stdout.buffer.write(line)
            sys.stdout.buffer.flush()

    bridge = Bridge(root, emit)
    try:
        with terminal_mode():
            while True:
                line = sys.stdin.buffer.readline(MAX_REQUEST + 1)
                if not line:
                    break
                request_id = None
                try:
                    if len(line) > MAX_REQUEST:
                        # Без накопления слишком длинной строки в памяти.
                        while line and not line.endswith(b"\n"):
                            line = sys.stdin.buffer.readline(MAX_REQUEST + 1)
                        raise ValueError("request too large")
                    if line.startswith(MARKER.encode("ascii")):
                        line = line[len(MARKER):]
                    request = json.loads(line)
                    if not isinstance(request, dict):
                        raise ValueError("request must be an object")
                    request_id = request.get("request_id")
                    if (isinstance(request_id, bool)
                            or not isinstance(request_id, (str, int))
                            or len(str(request_id)) > 128):
                        request_id = None
                        raise ValueError("invalid request_id")
                    result = bridge.dispatch(request)
                    emit({"request_id": request_id, "result": result})
                except (ValueError, KeyError, TypeError, OSError, RuntimeError) as error:
                    # Исключения не должны отражать argv, данные или окружение.
                    message = str(error) if type(error) is ValueError else type(error).__name__
                    emit({"request_id": request_id, "error": message})
    finally:
        bridge.close()


def main():
    if len(sys.argv) != 2:
        sys.stderr.write("Usage: python3 office_bridge.py ROOT\n")
        return 2

    def interrupted(signum, frame):
        for name in ("SIGTERM", "SIGINT", "SIGHUP"):
            if hasattr(signal, name):
                signal.signal(getattr(signal, name), signal.SIG_IGN)
        raise SystemExit(128 + signum)

    for name in ("SIGTERM", "SIGINT", "SIGHUP"):
        if hasattr(signal, name):
            signal.signal(getattr(signal, name), interrupted)
    try:
        serve(sys.argv[1])
    except (OSError, ValueError):
        sys.stderr.write("office_bridge: transport or root unavailable\n")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
