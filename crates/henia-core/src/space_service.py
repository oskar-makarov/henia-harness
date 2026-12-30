"""Start only an already installed, explicitly described Office service."""
import contextlib
import errno
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import socket
import stat
import subprocess
import sys
import time
import urllib.request
from urllib.parse import urlsplit

# Доверенный caller внедряет embedded office_update, не import из remote cwd.
UPDATE_API = None


class ServiceError(Exception):
    pass


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, request, fp, code, message, headers, new_url):
        return None


def fail(code):
    raise ServiceError(code)


class _PortReservation:
    def __init__(self, host):
        self._host = host

    def close(self):
        self._host._release_port(self)


class Host:
    """POSIX operations, replaceable by an in-memory lifecycle adapter in tests."""
    clock = staticmethod(time.monotonic)
    sleep = staticmethod(time.sleep)

    def check_owner(self, info, private=False, executable=False):
        if private:
            if info.st_uid != os.getuid() or stat.S_IMODE(info.st_mode) != 0o600 or info.st_nlink != 1:
                fail("unsafe_private_file")
        elif info.st_uid not in (0, os.getuid()) or info.st_mode & 0o022:
            fail("unsafe_owner")
        if executable and not info.st_mode & 0o111:
            fail("invalid_python")

    def check_directory(self, path, owned=False, ancestor=False):
        info = path.stat()
        if not stat.S_ISDIR(info.st_mode):
            fail("invalid_directory")
        if (ancestor and str(path) in ("/tmp", "/var/tmp") and info.st_uid == 0
                and info.st_mode & stat.S_ISVTX):
            return
        if owned and info.st_uid != os.getuid():
            fail("unsafe_owner")
        self.check_owner(info)

    @contextlib.contextmanager
    def lock(self, fd):
        import fcntl
        end = self.clock() + 1
        while True:
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                if self.clock() >= end:
                    fail("lock_busy")
                self.sleep(0.05)
        try:
            yield
        finally:
            fcntl.flock(fd, fcntl.LOCK_UN)

    def alive(self, pid):
        if pid is None:
            return False
        try:
            os.kill(pid, 0)
            return not self.defunct(pid)
        except ProcessLookupError:
            return False
        except PermissionError:
            return True

    def defunct(self, pid):
        # В контейнере без init завершённый процесс остаётся zombie навсегда.
        try:
            return Path("/proc/%d/stat" % pid).read_bytes().rpartition(b")")[2].split()[0] == b"Z"
        except (OSError, IndexError):
            return False

    def bind(self, sock, address):
        # Linux держит порт закрытого сервера в TIME_WAIT около минуты. SO_REUSEADDR
        # пропускает только это: живой listener по-прежнему даёт EADDRINUSE. После bind
        # флаг снимается, чтобы никто не занял порт рядом с резервом.
        try:
            sock.bind(address)
        except OSError as error:
            if error.errno != errno.EADDRINUSE or os.name != "posix":
                raise
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            sock.bind(address)
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 0)

    def port_used(self, cfg):
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
            try:
                self.bind(sock, (cfg["bind"], cfg["port"]))
                return False
            except OSError as e:
                if e.errno == errno.EADDRINUSE:
                    return True
                fail("port_probe_failed")

    def update_processes(self, cfg):
        # Никаких argv/env. Неоднозначный Python блокирует cold activation.
        if os.name != "posix" or not Path("/proc").is_dir():
            return "ambiguous"
        expected = Path(cfg["core"])
        python = Path(cfg["python"]).stat()
        entries = list(Path("/proc").iterdir())
        if len(entries) > 8192:
            return "ambiguous"
        for process in entries:
            if not process.name.isdigit() or int(process.name) == os.getpid():
                continue
            try:
                if process.stat().st_uid != os.getuid():
                    continue
                exe = process / "exe"
                if os.readlink(exe).removesuffix(" (deleted)") == str(expected):
                    return "alive"
                info = exe.stat()
                if (info.st_dev, info.st_ino) == (python.st_dev, python.st_ino):
                    return "ambiguous"
            except FileNotFoundError:
                continue
            except OSError:
                return "ambiguous"
        return "absent"

    def reserve_port(self, cfg):
        if (type(self).update_processes is not Host.update_processes
                and type(self).managed_update_processes is Host.managed_update_processes):
            return None
        if os.name != "posix" or not Path("/proc").is_dir():
            return None
        try:
            address = (cfg["bind"], cfg["port"])
            if (str(ipaddress.IPv4Address(address[0])) != address[0]
                    or type(address[1]) is not int or not 1 <= address[1] <= 65535):
                return None
        except (KeyError, TypeError, ValueError):
            return None
        sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        try:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 0)
            if hasattr(socket, "SO_REUSEPORT"):
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 0)
            self.bind(sock, address)
            info = os.fstat(sock.fileno())
            reservation = _PortReservation(self)
            reservations = self.__dict__.setdefault("_port_reservations", {})
            reservations[reservation] = (sock, os.getpid(), sock.fileno(), (info.st_dev, info.st_ino),
                                         {k: v for k, v in cfg.items() if k != "sha256"}, address)
            return reservation
        except OSError as error:
            sock.close()
            fail("listener_ambiguous" if error.errno == errno.EADDRINUSE else "port_probe_failed")

    def validate_port_reservation(self, cfg, reservation):
        if type(reservation) is not _PortReservation or reservation._host is not self:
            return False
        record = self.__dict__.get("_port_reservations", {}).get(reservation)
        if record is None:
            return False
        sock, pid, fd, inode, expected, address = record
        try:
            if pid != os.getpid() or expected != {k: v for k, v in cfg.items() if k != "sha256"}:
                return False
            info = os.fstat(fd)
            if (sock.fileno() != fd or (info.st_dev, info.st_ino) != inode or not stat.S_ISSOCK(info.st_mode)
                    or sock.family != socket.AF_INET or sock.type != socket.SOCK_STREAM
                    or sock.getsockname() != address or address != (cfg["bind"], cfg["port"])
                    or sock.getsockopt(socket.SOL_SOCKET, socket.SO_TYPE) != socket.SOCK_STREAM
                    or sock.getsockopt(socket.SOL_SOCKET, socket.SO_ACCEPTCONN) != 0
                    or sock.getsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR) != 0
                    or hasattr(socket, "SO_REUSEPORT") and sock.getsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT) != 0):
                return False
            try:
                sock.getpeername()
            except OSError as error:
                return error.errno == errno.ENOTCONN
            return False
        except (OSError, KeyError, TypeError, ValueError):
            return False

    def _release_port(self, reservation):
        record = self.__dict__.get("_port_reservations", {}).pop(reservation, None)
        if record is None:
            return
        sock, pid, fd, inode, _, _ = record
        try:
            info = os.fstat(fd)
            owned = pid == os.getpid() and sock.fileno() == fd and (info.st_dev, info.st_ino) == inode
        except OSError:
            owned = False
        if owned:
            sock.close()
        else:
            # Не закрывать чужой descriptor, если исходный FD уже переиспользован.
            sock.detach()

    def foreign(self, process, core):
        """Чужой ли это процесс, если его exe прочитать нельзя: защищённый (ssh-agent, codex) или
        уже завершающийся потомок. Имя и cmdline видны и у них, а ядро их не меняет."""
        try:
            return ((process / "comm").read_bytes().rstrip(b"\n") != os.fsencode(core.name)[:15]
                    and (process / "cmdline").read_bytes().split(b"\0")[0] != os.fsencode(str(core)))
        except OSError:
            return False

    def managed_update_processes(self, cfg, reservation):
        # Остановленное ядро ещё миг завершается: ждём, а не отказываемся от замены.
        end = self.clock() + 5
        while True:
            status = self.scan_update_processes(cfg, reservation)
            if status != "ambiguous" or self.clock() >= end:
                return status
            self.sleep(0.1)

    def scan_update_processes(self, cfg, reservation):
        if not self.validate_port_reservation(cfg, reservation):
            return "ambiguous"
        try:
            expected = Path(cfg["core"])
            installed = expected.stat()
            if not stat.S_ISREG(installed.st_mode):
                return "ambiguous"
            entries = list(Path("/proc").iterdir())
            if len(entries) > 8192:
                return "ambiguous"
            for process in entries:
                if not process.name.isdigit():
                    continue
                try:
                    if process.stat().st_uid != os.getuid():
                        continue
                    exe = process / "exe"
                    raw = os.readlink(exe)
                    if raw in (str(expected), str(expected) + " (deleted)"):
                        return "alive"
                    info = exe.stat()
                    if (info.st_dev, info.st_ino) == (installed.st_dev, installed.st_ino):
                        return "alive"
                except FileNotFoundError:
                    try:
                        process.stat()
                    except FileNotFoundError:
                        continue
                    except OSError:
                        return "ambiguous"
                    if self.defunct(int(process.name)) or self.foreign(process, expected):
                        continue
                    return "ambiguous"
                except OSError:
                    if self.foreign(process, expected):
                        continue
                    return "ambiguous"
        except (OSError, KeyError, TypeError, ValueError):
            return "ambiguous"
        return "absent" if self.validate_port_reservation(cfg, reservation) else "ambiguous"

    def healthy(self, cfg, timeout):
        request = urllib.request.Request("http://127.0.0.1:%d/health" % cfg["port"],
                                         headers={"Origin": cfg["origin"]})
        try:
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
            with opener.open(request, timeout=timeout) as response:
                body = json.loads(response.read(2049))
                return (isinstance(body, dict) and response.status == 200 and body.get("service") == "henia-office"
                        and body.get("protected") is True and type(body.get("version")) is int
                        and body["version"] == 1
                        and response.headers.get("Access-Control-Allow-Origin") == cfg["origin"])
        except (OSError, ValueError):
            return False

    def spawn(self, cfg, log):
        return subprocess.Popen([cfg["python"], "-B", cfg["server"], "--root", cfg["root"],
            "--token-file", cfg["token_file"], "--origin", cfg["origin"], "--bind", cfg["bind"],
            "--port", str(cfg["port"]), "--core", cfg["core"], "--data-dir", cfg["data_dir"]],
            cwd=str(Path(cfg["server"]).parent), stdin=subprocess.DEVNULL,
            stdout=log, stderr=subprocess.STDOUT, close_fds=True, start_new_session=True)


def path_checked(value, directory=False):
    if not isinstance(value, str) or any(ord(c) < 32 for c in value):
        fail("invalid_path")
    path = Path(value)
    if not path.is_absolute() or str(path) != value or ".." in path.parts:
        fail("invalid_path")
    for component in reversed((path, *path.parents)):
        if component.is_symlink():
            fail("symlink_path")
    if directory and not path.is_dir():
        fail("invalid_directory")
    return path


def regular(path, host, private=False, executable=False):
    path_checked(str(path))
    directories(path.parent, host)
    info = path.lstat()
    if not stat.S_ISREG(info.st_mode):
        fail("invalid_file")
    host.check_owner(info, private, executable)
    return info


def directories(path, host, owned=False):
    path_checked(str(path), directory=True)
    host.check_directory(path, owned=owned)
    for ancestor in path.parents:
        host.check_directory(ancestor, ancestor=True)


@contextlib.contextmanager
def private_file(path, host, flags=0, create=False):
    path_checked(str(path))
    if path.exists():
        regular(path, host, private=True)
    fd = os.open(path, flags | getattr(os, "O_NOFOLLOW", 0) | (os.O_CREAT if create else 0), 0o600)
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode):
            fail("invalid_file")
        host.check_owner(info, private=True)
        if (info.st_dev, info.st_ino) != (path.lstat().st_dev, path.lstat().st_ino):
            fail("file_changed")
        yield fd
    finally:
        os.close(fd)


def load_config(base, origin, port, host):
    base = path_checked(str(base), directory=True)
    directories(base, host, owned=True)
    try:
        with private_file(base / "service.json", host) as fd:
            raw = os.read(fd, 16385)
    except FileNotFoundError:
        fail("config_missing")
    if len(raw) > 16384:
        fail("invalid_config")
    try:
        cfg = json.loads(raw)
    except (ValueError, UnicodeError):
        fail("invalid_config")
    return validate_config(base, cfg, origin, port, host)


def validate_config(base, cfg, origin, port, host, verify_hashes=True):
    fields = {"schema", "root", "python", "server", "bridge", "core", "data_dir", "token_file",
              "origin", "bind", "port", "sha256"}
    if not isinstance(cfg, dict) or set(cfg) != fields or type(cfg["schema"]) is not int or cfg["schema"] != 1:
        fail("invalid_config")
    parsed = urlsplit(origin)
    if (parsed.scheme != "https" or not parsed.netloc or parsed.username or parsed.password
            or parsed.path or parsed.query or parsed.fragment or cfg["origin"] != origin):
        fail("origin_mismatch")
    if type(cfg["port"]) is not int or cfg["port"] != port or not 1 <= port <= 65535:
        fail("port_mismatch")
    try:
        if str(ipaddress.IPv4Address(cfg["bind"])) != cfg["bind"]:
            fail("invalid_bind")
    except (ValueError, TypeError):
        fail("invalid_bind")
    root = path_checked(cfg["root"], directory=True)
    data = path_checked(cfg["data_dir"], directory=True)
    directories(root, host, owned=True)
    directories(data, host, owned=True)
    if not base.is_relative_to(root) or not data.is_relative_to(root) or data == root:
        fail("path_outside_root")
    for name, filename in (("server", "office_server.py"), ("bridge", "office_bridge.py"), ("core", "henia-core")):
        if path_checked(cfg[name]) != base / filename:
            fail("installed_path_mismatch")
    if not path_checked(cfg["token_file"]).is_relative_to(base):
        fail("token_outside_base")
    if Path(cfg["token_file"]) != base / "connection-key":
        fail("installed_path_mismatch")
    for name in ("python", "server", "bridge", "core", "token_file"):
        regular(path_checked(cfg[name]), host, private=name == "token_file", executable=name == "python")
    if not isinstance(cfg["sha256"], dict) or set(cfg["sha256"]) != {"server", "bridge", "core"}:
        fail("invalid_hash")
    for name in ("server", "bridge", "core"):
        expected = cfg["sha256"][name]
        if not isinstance(expected, str) or len(expected) != 64 or any(c not in "0123456789abcdef" for c in expected):
            fail("invalid_hash")
        if not verify_hashes:
            continue
        digest = hashlib.sha256()
        with open(cfg[name], "rb") as source:
            for chunk in iter(lambda: source.read(1024 * 1024), b""):
                digest.update(chunk)
        if digest.hexdigest() != expected:
            fail("hash_mismatch")
    return cfg


def saved_pid(base, host):
    try:
        with private_file(base / "service.pid", host) as fd:
            raw = os.read(fd, 33).strip()
    except FileNotFoundError:
        return None
    if not raw:
        return None
    if len(raw) > 32 or not raw.isdigit() or not 1 < int(raw) <= 2147483647:
        fail("invalid_pid")
    return int(raw)


def bootstrap(base, origin, port=41871, timeout=8, host=None, update=None):
    if host is None and os.name != "posix":
        return {"state": "error", "error": "unsupported_platform"}
    host = host or Host()
    try:
        base = Path(base)
        journal = base / ".office-update-journal.json"
        if journal.exists() or journal.is_symlink():
            update = update or UPDATE_API
            if update is None:
                fail("update_recovery_unavailable")
            from types import SimpleNamespace
            recovery = update.recover(base, origin, port, SimpleNamespace(**globals()), host)
            if recovery["state"] not in ("clean", "recovered"):
                fail("update_recovery_required")
        cfg = load_config(base, origin, port, host)
        with private_file(base / "service.lock", host, os.O_RDWR, create=True) as lock:
            with host.lock(lock):
                # Не брать update.lock после service.lock. Следующий вызов
                # восстановит tuple в правильном порядке update -> service.
                if journal.exists() or journal.is_symlink():
                    fail("update_recovery_required")
                if load_config(base, origin, port, host) != cfg:
                    fail("config_changed")
                pid = saved_pid(base, host)
                alive = host.alive(pid)
                used = host.port_used(cfg)
                if used:
                    if alive and host.healthy(cfg, 0.5):
                        return {"state": "running"}
                    fail("listener_ambiguous")
                if alive:
                    return {"state": "starting"}
                # Recheck immediately before creating the single detached process.
                if load_config(base, origin, port, host) != cfg:
                    fail("config_changed")
                with private_file(base / "runtime.log", host, os.O_WRONLY | os.O_APPEND, create=True) as log:
                    with private_file(base / "service.pid", host, os.O_RDWR, create=True) as pid_fd:
                        try:
                            child = host.spawn(cfg, log)
                        except OSError:
                            fail("spawn_failed")
                        os.ftruncate(pid_fd, 0)
                        os.write(pid_fd, (str(child.pid) + "\n").encode("ascii"))
                        os.fsync(pid_fd)
                end = host.clock() + min(8, max(0, timeout))
                while True:
                    if child.poll() is not None:
                        child.wait()
                        fail("start_failed")
                    remaining = end - host.clock()
                    if remaining <= 0:
                        return {"state": "starting"}
                    if host.healthy(cfg, min(0.25, remaining)):
                        return {"state": "started"}
                    host.sleep(min(0.1, max(0, end - host.clock())))
    except ServiceError as e:
        return {"state": "error", "error": str(e)}
    except (OSError, ValueError, TypeError, KeyError):
        return {"state": "error", "error": "service_io"}


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    if len(argv) != 1:
        result = {"state": "error", "error": "invalid_arguments"}
    else:
        result = bootstrap(Path.home() / ".cache" / "henia-office", argv[0])
    print(json.dumps(result, separators=(",", ":")))


if __name__ == "__main__":
    main()
