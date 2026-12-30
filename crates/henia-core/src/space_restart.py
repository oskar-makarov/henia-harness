"""Остановка модуля ради подготовленного обновления. Выполняется в namespace space_update.py:
отдельный файл, чтобы программа подготовки не несла лишнего и помещалась в команду терминала."""
import signal
import threading


def sessions_busy(cfg):
    """Идёт ли сейчас чей-то ход. Читает только состояния; сомнение считается занятостью."""
    path = Path(cfg["data_dir"]) / "henia.db"
    if not path.exists():
        return False
    try:
        import sqlite3
    except ImportError:
        return True
    try:
        with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True, timeout=2)) as db:
            return any(json.loads(info).get("state") in ("running", "waiting_for_user")
                       for (info,) in db.execute("SELECT info FROM sessions"))
    except (sqlite3.Error, ValueError, AttributeError):
        return True


def module_processes(base, cfg, host, proc=Path("/proc")):
    """Процессы именно этой установки: её office_server.py и её ядро. pid-файл может устареть."""
    server, core, uid = os.fsencode(str(base / "office_server.py")), str(cfg["core"]), os.getuid() if hasattr(os, "getuid") else 0
    servers, cores = [], []
    for entry in proc.iterdir():
        if not entry.name.isdigit() or int(entry.name) == os.getpid():
            continue
        try:
            if entry.stat().st_uid != uid:
                continue
            arguments = (entry / "cmdline").read_bytes().split(b"\0")
            if server in arguments[1:4]:
                servers.append(int(entry.name))
            elif os.readlink(entry / "exe").removesuffix(" (deleted)") == core:
                cores.append(int(entry.name))
        except OSError:
            continue
    return servers, cores


def live_server(roots, own, proc=Path("/proc")):
    """Держит ли кто-то из потомков модуля открытый порт: сервер, поднятый агентом для человека."""
    listening, parents = set(), {}
    for name in ("tcp", "tcp6"):
        try:
            rows = (proc / "net" / name).read_text().splitlines()[1:]
        except OSError:
            continue
        listening.update("socket:[%s]" % row.split()[9] for row in rows if row.split()[3] == "0A")
    for entry in proc.iterdir():
        if entry.name.isdigit():
            try:
                parents[int(entry.name)] = int((entry / "stat").read_bytes().rpartition(b")")[2].split()[1])
            except (OSError, IndexError):
                continue
    family = set(roots)
    while True:
        more = {pid for pid, parent in parents.items() if parent in family} - family
        if not more:
            break
        family |= more
    for pid in family - set(own):
        try:
            if any(os.readlink(fd) in listening for fd in (proc / str(pid) / "fd").iterdir()):
                return True
        except OSError:
            continue
    return False


def stop_running(base, service, update, trust, target_version, origin, host, only_idle=False,
                 proc=Path("/proc"), kill=os.kill, wait=15):
    """Останавливает установленный модуль, только если для него подготовлено обновление.
    None: останавливать нечего или незачем; "module_busy", "stop_failed": модуль не тронут или жив."""
    with update_lock(base, service, host):
        value = pending(base, service, update, host)
        if value is None or value["target_version"] != target_version or value["manifest_sha256"] != trust["manifest_sha256"]:
            return None
        checked_stage(base, value, trust, service, update, host)
        cfg = service.load_config(base, origin, 41871, host)
    if rejected(base, service, update, host, trust, target_version):
        return None
    if all(cfg["sha256"][key] == trust["files"][name]["sha256"] for key, name in update.FILES.items()):
        return None
    servers, cores = module_processes(base, cfg, host, proc)
    if not servers and not cores:
        return None
    if only_idle and (sessions_busy(cfg) or live_server(servers + cores, servers + cores, proc)):
        return "module_busy"

    def finish(pids, number, seconds):
        for pid in pids:
            try:
                kill(pid, number)
            except ProcessLookupError:
                pass
        deadline = time.monotonic() + seconds
        while any(map(host.alive, pids)) and time.monotonic() < deadline:
            time.sleep(0.1)
        return not any(map(host.alive, pids))

    # Сервер сам закрывает своё ядро; отдельно гасится только ядро, пережившее сервер.
    if not finish(servers, signal.SIGTERM, wait) and not finish(servers, signal.SIGKILL, 2):
        return "stop_failed"
    cores = module_processes(base, cfg, host, proc)[1]
    if not finish(cores, signal.SIGINT, 5) and not finish(cores, signal.SIGKILL, 2):
        return "stop_failed"
    return None


# Причины вне пакета: из-за них исправный пакет нельзя помечать негодным.
ENVIRONMENT = ("listener_ambiguous", "port_probe_failed", "lock_busy")


@contextlib.contextmanager
def outlive_terminal():
    """Начатая замена доходит до конца, даже если платформа закрыла терминал. Обработчик
    возвращается до запуска модуля: его потомки должны завершаться по SIGHUP как обычно."""
    if not hasattr(signal, "SIGHUP") or threading.current_thread() is not threading.main_thread():
        yield
        return
    previous = signal.signal(signal.SIGHUP, signal.SIG_IGN)
    try:
        yield
    finally:
        signal.signal(signal.SIGHUP, previous)


def replace_prepared(base, service, update, trust, target_version, origin, host, restart):
    """(почему модуль не остановлен, итог замены файлов)."""
    if trust is None:
        return None, {"state": "none"}
    if restart:
        try:
            stopped = stop_running(base, service, update, trust, target_version, origin, host, restart == "idle")
        except service.ServiceError as error:
            stopped = str(error)
        except (OSError, ValueError, KeyError, TypeError, update.UpdateError):
            stopped = "stop_failed"
        if stopped:
            return stopped, {"state": "none"}
    return None, activate_pending(base, service, update, trust, target_version, origin, host)


def bootstrap_update(base, service, update, trust, target_version, origin, host=None, rpc=local_rpc, restart=None):
    """Один connect: recovery, cold replace, bootstrap, readiness. Живой candidate не останавливается.
    restart: None, "idle" (только когда никто не работает) или "force" (по слову владельца)."""
    base = Path(base)
    host = host or service.Host()
    service.UPDATE_API = update
    with outlive_terminal():
        stopped, preparation = replace_prepared(base, service, update, trust, target_version, origin, host, restart)
    if stopped:
        return {"state": "error", "error": stopped}
    # bootstrap сам восстанавливает journal перед чтением потенциально смешанного tuple.
    response = service.bootstrap(base, origin, timeout=8, host=host, update=update)
    if preparation.get("state") != "activated":
        if preparation.get("state") in ("none", "clean"):
            return response
        return {**response, "update_error": str(preparation.get("error") or preparation.get("state"))}
    if response.get("state") in ("running", "started"):
        if finish_pending(base, service, update, trust, target_version, origin, host, rpc, preparation["stage_id"]):
            return {**response, "update_version": target_version}
        return response
    # rollback проверяет exact candidate tuple, PID/core absence и свободный порт под locks.
    rollback = update.rollback(base, preparation["stage_id"], origin, service, host)
    if rollback.get("state") == "rolled_back":
        if response.get("error") not in ENVIRONMENT:
            reject_after_rollback(base, service, update, trust, target_version, preparation["stage_id"], host)
        refused = str(response.get("error") or "candidate_rejected")
        return {**service.bootstrap(base, origin, timeout=8, host=host, update=update), "update_error": refused}
    return response
