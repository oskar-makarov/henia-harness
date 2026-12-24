"""Henia on the user's own server, reached over ssh. Runs once per action, reads its package
from stdin and answers with one marked JSON line. Everything lives in one folder of the home
folder; root is never needed. `service`, `update` and `job` are the modules of the Office
runtime: the same descriptor, start and journalled replacement."""
import json
import os
from pathlib import Path
import platform
import re
import secrets
import shutil
import signal
import socket
import stat
import subprocess
import sys
import time
import uuid

NAME = ".henia-server"
ORIGIN = "https://ssh.henia.invalid"
# Below the ports Linux hands out by itself.
PORTS = range(21000, 29000)
KIND = "henia-ssh-server"
NEED_MB = 400


class Refused(Exception):
    pass


def home_of():
    return Path(os.path.realpath(os.path.expanduser("~")))


def marker(base):
    """The version, only for a folder this script made."""
    path = base / "install.json"
    try:
        info = base.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or path.is_symlink():
            return None
        value = json.loads(path.read_text())
    except (OSError, ValueError):
        return None
    if not isinstance(value, dict) or value.get("kind") != KIND or not isinstance(value.get("version"), str):
        return None
    return value["version"]


def write_marker(base, version):
    temporary = base / ("install.json." + uuid.uuid4().hex)
    update.create(temporary, json.dumps({"kind": KIND, "version": version}).encode())
    os.replace(temporary, base / "install.json")


def config(base, host):
    """The descriptor, checked with its files. The port comes from the file itself."""
    try:
        with service.private_file(base / "service.json", host) as fd:
            port = json.loads(os.read(fd, 16385))["port"]
    except (FileNotFoundError, KeyError, ValueError, TypeError):
        raise Refused("damaged") from None
    return service.load_config(base, ORIGIN, port, host)


def rpc(cfg, operation, timeout=10):
    import http.client
    token = Path(cfg["token_file"]).read_text().strip()
    connection = http.client.HTTPConnection("127.0.0.1", cfg["port"], timeout=timeout)
    try:
        connection.request("POST", "/rpc", json.dumps({"op": operation}),
                           {"Authorization": "Bearer " + token, "Origin": ORIGIN, "Content-Type": "application/json"})
        response = connection.getresponse()
        body = response.read(262145)
        return json.loads(body)["result"] if response.status == 200 else None
    except (OSError, ValueError, KeyError, http.client.HTTPException):
        return None
    finally:
        connection.close()


def processes(base, cfg, host):
    servers, cores = job.module_processes(base, cfg, host)
    return servers + cores


def busy(base, cfg, host):
    alive = processes(base, cfg, host)
    return bool(alive) and (job.sessions_busy(cfg) or job.live_server(alive, alive))


def stop(base, cfg, host):
    def end(pids, number, seconds):
        for pid in pids:
            try:
                os.kill(pid, number)
            except ProcessLookupError:
                pass
        deadline = time.monotonic() + seconds
        while any(map(host.alive, pids)) and time.monotonic() < deadline:
            time.sleep(0.1)
        return not any(map(host.alive, pids))

    # The server closes its core itself; a core that outlived it is ended apart.
    servers, _ = job.module_processes(base, cfg, host)
    if not end(servers, signal.SIGTERM, 15) and not end(servers, signal.SIGKILL, 2):
        raise Refused("stop_failed")
    _, cores = job.module_processes(base, cfg, host)
    if not end(cores, signal.SIGINT, 5) and not end(cores, signal.SIGKILL, 2):
        raise Refused("stop_failed")


def login_path():
    """The path of a terminal: ssh gives a command a short one, without what the user's
    shell adds, such as node from nvm or CLI agents."""
    shell = os.environ.get("SHELL", "")
    if os.path.basename(shell) not in ("bash", "zsh", "sh", "dash", "ksh"):
        return None
    try:
        done = subprocess.run([shell, "-lic", 'printf "\\n@@path:%s\\n" "$PATH"'], stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=10, start_new_session=True)
    except (OSError, subprocess.TimeoutExpired):
        return None
    found = re.findall(r"^@@path:(/[^\x00-\x1f]*)$", done.stdout.decode("utf8", "replace"), re.M)
    return found[-1] if found else None


# As the user's system has it. Henia's own files are private, the agents' work is not.
USER_MASK = os.umask(0o077)
os.umask(USER_MASK)


def start(base, cfg, host):
    before = os.umask(USER_MASK)
    try:
        return start_as_user(base, cfg, host)
    finally:
        os.umask(before)


def start_as_user(base, cfg, host):
    os.environ["PATH"] = login_path() or os.environ.get("PATH", "/usr/local/bin:/usr/bin:/bin")
    # The core outlives this connection: nothing of it is to be used later.
    for name in ("SSH_CLIENT", "SSH_CONNECTION", "SSH_TTY", "SSH_AUTH_SOCK"):
        os.environ.pop(name, None)
    deadline = time.monotonic() + 40
    while True:
        state = service.bootstrap(base, ORIGIN, cfg["port"], timeout=8, host=host, update=update)
        if state["state"] in ("running", "started"):
            return state["state"]
        if state["state"] != "starting" or time.monotonic() > deadline:
            raise Refused(state.get("error", "start_failed"))
        time.sleep(0.3)


def connection(base, host):
    cfg = config(base, host)
    state = start(base, cfg, host)
    return {"state": state, "port": cfg["port"], "token": Path(cfg["token_file"]).read_text().strip()}


def system_name():
    name = platform.system() + " " + platform.release()
    try:
        for line in Path("/etc/os-release").read_text().splitlines():
            if line.startswith("PRETTY_NAME="):
                name = line.split("=", 1)[1].strip().strip('"')
    except OSError:
        pass
    return "%s, %s" % (name[:80], platform.machine())


def check(host):
    home = home_of()
    base = home / NAME
    result = {"system": system_name(), "problem": None, "installed": marker(base)}
    if sys.platform != "linux":
        return {**result, "problem": "not_linux"}
    if platform.machine() not in ("x86_64", "AMD64"):
        return {**result, "problem": "arch"}
    if sys.version_info < (3, 9):
        return {**result, "problem": "old_python", "detail": platform.python_version()}
    disk = os.statvfs(home)
    result["free_mb"] = min(disk.f_bavail * disk.f_frsize >> 20, 0xffffffff)
    try:
        service.directories(home, host, owned=True)
        service.regular(Path(os.path.realpath(sys.executable)), host, executable=True)
    except service.ServiceError as error:
        return {**result, "problem": "home", "detail": str(error)}
    if disk.f_flag & os.ST_NOEXEC:
        return {**result, "problem": "home", "detail": "noexec"}
    if result["installed"] is None and result["free_mb"] < NEED_MB:
        return {**result, "problem": "no_space"}
    if result["installed"] is None and (base.exists() or base.is_symlink()):
        return {**result, "problem": "home", "detail": "%s is in the way" % base}
    return result


def free_port():
    for _ in range(200):
        port = PORTS.start + secrets.randbelow(len(PORTS))
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
            try:
                sock.bind(("127.0.0.1", port))
                return port
            except OSError:
                continue
    raise Refused("no_port")


def members_of(trust, raw):
    if len(raw) != trust["asset_size"] or update.sha(raw) != trust["asset_sha256"]:
        raise Refused("asset_mismatch")
    return update.archive_members(raw, trust)


def runs(core, folder):
    """An older system cannot load the core: found out before anything is replaced."""
    try:
        done = subprocess.run([str(core), "--help"], cwd=str(folder), stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30)
    except (OSError, subprocess.TimeoutExpired):
        raise Refused("old_system") from None
    if done.returncode != 0 or b"henia-core" not in done.stdout:
        raise Refused("old_system")


def install(host, trust, version, raw):
    problem = check(host)
    if problem["problem"]:
        raise Refused(problem["problem"])
    home = home_of()
    base = home / NAME
    if problem["installed"] is not None:
        raise Refused("installed_already")
    members = members_of(trust, raw)
    # Made beside the final place and renamed: a broken upload leaves no half of a server.
    folder = home / (NAME + ".new-" + uuid.uuid4().hex)
    folder.mkdir(mode=0o700)
    try:
        for name, contents in members.items():
            update.create(folder / name, contents, 0o700 if name == "henia-core" else 0o600)
        runs(folder / "henia-core", folder)
        (folder / "data").mkdir(mode=0o700)
        update.create(folder / "connection-key", secrets.token_urlsafe(32).encode())
        update.create(folder / "service.json", update.encoded({
            "schema": 1, "root": str(home), "python": os.path.realpath(sys.executable),
            "server": str(base / "office_server.py"), "bridge": str(base / "office_bridge.py"),
            "core": str(base / "henia-core"), "data_dir": str(base / "data"),
            "token_file": str(base / "connection-key"), "origin": ORIGIN, "bind": "127.0.0.1",
            "port": free_port(),
            "sha256": {role: trust["files"][name]["sha256"] for role, name in update.FILES.items()}}))
        write_marker(folder, version)
        update.sync_dir(folder)
        os.rename(folder, base)
    except BaseException:
        shutil.rmtree(folder, ignore_errors=True)
        raise
    return connection(base, host)


def replace(base, host, trust, version, raw, force):
    cfg = config(base, host)
    if all(cfg["sha256"][role] == trust["files"][name]["sha256"] for role, name in update.FILES.items()):
        write_marker(base, version)
        return connection(base, host)
    if not force and busy(base, cfg, host):
        return {"state": "busy"}
    if cfg["sha256"]["core"] not in trust["compatibility"]["allowed_old_core_sha256"]:
        raise Refused("incompatible_old_core")
    names = [base / (kind + uuid.uuid4().hex) for kind in ("asset-", "trusted-")]
    try:
        update.create(names[0], raw)
        update.create(names[1], update.encoded(trust))
        staged = update.stage(base, names[0], names[1], service, host)
    finally:
        for name in names:
            name.unlink(missing_ok=True)
    if staged["state"] != "staged":
        raise Refused(staged.get("error", "update_io"))
    stage = base / (update.PREFIX + staged["stage_id"])
    try:
        # The file as staged runs from a copy of its own: the stage keeps its modes.
        probe = base / ("probe-" + uuid.uuid4().hex)
        try:
            update.create(probe, (stage / "henia-core").read_bytes(), 0o700)
            runs(probe, base)
        finally:
            probe.unlink(missing_ok=True)
        # Asked again: the upload took its time.
        if not force and busy(base, cfg, host):
            return {"state": "busy"}
        stop(base, cfg, host)
        done = update.activate(base, staged["stage_id"], ORIGIN, service, host, cfg["port"])
        if done["state"] != "activated":
            start(base, cfg, host)
            raise Refused(done.get("error", "update_" + done["state"]))
        try:
            result = connection(base, host)
            info = rpc(config(base, host), "runtime_info")
            if not isinstance(info, dict) or info.get("version") != version:
                raise Refused("update_not_ready")
        except (Refused, service.ServiceError):
            stop(base, config(base, host), host)
            back = update.rollback(base, staged["stage_id"], ORIGIN, service, host, cfg["port"])
            if back["state"] != "rolled_back":
                raise Refused("rollback_failed") from None
            start(base, cfg, host)
            raise Refused("update_rolled_back") from None
        write_marker(base, version)
        return result
    finally:
        # While a journal is open the stage holds the only copy of the old files.
        if not update.journal_present(base):
            shutil.rmtree(stage, ignore_errors=True)


def look(base, host):
    result = {"installed": marker(base), "running": False, "busy": False, "found": repositories(home_of())}
    if result["installed"] is not None:
        cfg = config(base, host)
        result["running"] = bool(processes(base, cfg, host))
        result["busy"] = busy(base, cfg, host)
    return result


def repositories(home):
    found, seen = [], 0
    level = [home]
    for _ in range(3):
        below = []
        for folder in level:
            try:
                entries = sorted(e for e in folder.iterdir() if not e.name.startswith("."))
            except OSError:
                continue
            for entry in entries:
                seen += 1
                if seen > 3000 or len(found) >= 50:
                    return found
                try:
                    if entry.is_symlink() or not entry.is_dir():
                        continue
                    if (entry / ".git").exists():
                        found.append(str(entry))
                    elif entry.name not in ("node_modules", "target", "snap"):
                        below.append(entry)
                except OSError:
                    continue
        level = below
    return found


def project(home, value):
    path = Path(os.path.expanduser(value))
    path = Path(os.path.realpath(path if path.is_absolute() else home / path))
    if not path.is_dir():
        raise Refused("no_folder")
    if not path.is_relative_to(home) or path == home or path.is_relative_to(home / NAME):
        raise Refused("folder_outside_home")
    return {"path": str(path), "name": path.name}


def preview(base, host):
    if marker(base) is None:
        raise Refused("not_installed")
    size, sessions = 0, 0
    for folder, _, files in os.walk(base):
        for name in files:
            try:
                size += os.lstat(os.path.join(folder, name)).st_size
            except OSError:
                continue
    database = base / "data" / "henia.db"
    if database.exists():
        try:
            import contextlib
            import sqlite3
            with contextlib.closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True, timeout=2)) as db:
                sessions = db.execute("SELECT count(*) FROM sessions").fetchone()[0]
        except (ImportError, sqlite3.Error):
            sessions = 0
    copies = 0
    try:
        copies = sum(1 for e in (base / "data" / "workspaces").iterdir() if re.fullmatch("[0-9a-f]{32}", e.name) and e.is_dir())
    except OSError:
        pass
    return {"path": str(base), "size_mb": max(1, size >> 20), "sessions": sessions, "copies": copies}


def remove(base, host):
    if marker(base) is None:
        raise Refused("not_installed")
    try:
        cfg = config(base, host)
    except (Refused, service.ServiceError):
        # A damaged one is deleted too, but only when nothing of it runs.
        cfg = {"core": str(base / "henia-core")}
    stop(base, cfg, host)
    if processes(base, cfg, host):
        raise Refused("stop_failed")
    gone = base.with_name(NAME + ".removed-" + uuid.uuid4().hex)
    os.rename(base, gone)
    shutil.rmtree(gone)
    return {"removed": True}


def act(request, raw):
    host = service.Host()
    base = home_of() / NAME
    action = request["action"]
    if action == "check":
        return check(host)
    if action == "install":
        return install(host, request["trust"], request["version"], raw)
    if action == "project":
        return project(home_of(), request["path"])
    if action == "look":
        return look(base, host)
    if action == "preview":
        return preview(base, host)
    if action == "remove":
        return remove(base, host)
    if marker(base) is None:
        raise Refused("not_installed")
    if action == "start":
        return connection(base, host)
    if action == "update":
        return replace(base, host, request["trust"], request["version"], raw, request["force"])
    if action == "stop":
        cfg = config(base, host)
        if not request["force"] and busy(base, cfg, host):
            return {"state": "busy"}
        stop(base, cfg, host)
        return {"state": "stopped"}
    raise Refused("unknown_action")


def main(request, raw):
    os.umask(0o077)
    try:
        return act(request, raw)
    except Refused as error:
        return {"error": str(error)}
    except (service.ServiceError, update.UpdateError) as error:
        return {"error": str(error)}
    except (OSError, ValueError, KeyError, TypeError) as error:
        return {"error": "server_io", "detail": type(error).__name__}
