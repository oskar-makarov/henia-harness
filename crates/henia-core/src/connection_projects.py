"""Identify empty, idle Henia utilities without deleting files or stopping processes."""
import hashlib
import configparser
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys

PROC = Path('/proc')
UTILITY = re.compile(r'henia-(?:office-service|connect|update)-[a-f0-9]{32}\Z')
SHELLS = {'bash', 'dash', 'sh', 'zsh'}


def read(path, limit):
    info = path.lstat()
    if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_nlink != 1 or info.st_size > limit:
        raise ValueError('unsafe_metadata')
    with path.open('rb') as stream:
        value = stream.read(limit + 1)
    after = path.lstat()
    if len(value) > limit or (info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns) != (after.st_dev, after.st_ino, after.st_size, after.st_mtime_ns, after.st_ctime_ns):
        raise ValueError('metadata_changed')
    return value


def process(pid):
    path = PROC / str(pid)
    if path.stat().st_uid != os.getuid():
        raise ValueError('process_owner')
    fields = (path / 'stat').read_text().rsplit(') ', 1)[1].split()
    return fields[19], os.readlink(path / 'exe'), os.readlink(path / 'cwd')


def pane(path):
    with (path / 'environ').open('rb') as stream:
        value = stream.read(65537)
    if len(value) > 65536:
        raise ValueError('environment_size')
    return next((item[10:].decode('ascii') for item in value.split(b'\0') if item.startswith(b'TMUX_PANE=')), None)


def parent_pane(pid, panes):
    """Terminal of a process that hides its exe, cwd and environment (ssh-agent, codex), told by
    its parents. None: a background service of no terminal, with no claim on an empty project."""
    for _ in range(64):
        pid = int((PROC / str(pid) / 'stat').read_text().rsplit(') ', 1)[1].split()[1])
        if pid <= 1:
            return None
        for name, root in panes.values():
            if root == pid:
                return name
        try:
            found = panes.get(pane(PROC / str(pid)))
        except PermissionError:
            continue
        if found:
            return found[0]
    raise ValueError('process_parents')


def empty_project(path):
    entries = []
    for entry in path.iterdir():
        entries.append(entry)
        if len(entries) > 1:
            return False
    if not entries:
        return True
    if len(entries) != 1 or entries[0].name != '.git' or entries[0].is_symlink() or not entries[0].is_dir():
        return False
    git = entries[0]
    if git.stat().st_uid != os.getuid():
        return False
    directories = {'branches', 'hooks', 'info', 'objects', 'objects/info', 'objects/pack', 'refs', 'refs/heads', 'refs/tags'}
    for index, child in enumerate(git.rglob('*')):
        if index >= 64:
            return False
        info = child.lstat()
        name = child.relative_to(git).as_posix()
        if info.st_uid != os.getuid() or stat.S_ISLNK(info.st_mode):
            return False
        if stat.S_ISDIR(info.st_mode):
            if name not in directories:
                return False
        elif name not in {'HEAD', 'config', 'description', 'info/exclude'}:
            if not name.startswith('hooks/') or not name.endswith('.sample'):
                return False
            template = Path('/usr/share/git-core/templates') / name
            if not template.is_file() or template.stat().st_size > 32768 or read(child, 32768) != template.read_bytes():
                return False
    head = read(git / 'HEAD', 256).decode().strip()
    if not re.fullmatch(r'ref: refs/heads/[A-Za-z0-9_./-]+', head):
        return False
    config = configparser.ConfigParser(interpolation=None)
    config.read_string(read(git / 'config', 4096).decode())
    if config.sections() != ['core'] or config['core'].get('repositoryformatversion') != '0' or config['core'].get('bare') != 'false':
        return False
    if set(config['core']) - {'repositoryformatversion', 'filemode', 'bare', 'logallrefupdates', 'ignorecase', 'precomposeunicode'}:
        return False
    if read(git / 'description', 1024).strip() != b"Unnamed repository; edit this file 'description' to name the repository.":
        return False
    return all(not line.strip() or line.lstrip().startswith('#') for line in read(git / 'info/exclude', 4096).decode().splitlines())


def terminal_waiter(path, executable, cwd, root, candidates):
    name = Path(cwd).name
    if name not in candidates or cwd != str(root / name):
        return False
    expected = f'tmux new-session -d -s {name} -c {cwd}; while tmux has-session -t {name} 2>/dev/null; do sleep 2; done'.encode()

    def wrapper(pid):
        _, exe, directory = process(pid)
        command = (PROC / str(pid) / 'cmdline').read_bytes()
        return Path(exe).name in SHELLS and directory == cwd and command == b'/bin/sh\0-c\0' + expected + b'\0'

    if Path(executable).name in SHELLS and wrapper(path.name):
        children = (path / 'task' / path.name / 'children').read_text().split()
        return all(process(pid)[2] == cwd and Path(process(pid)[1]).name == 'sleep'
                   and (PROC / pid / 'cmdline').read_bytes() == b'sleep\0' + b'2\0' for pid in children)
    if Path(executable).name == 'sleep' and (path / 'cmdline').read_bytes() == b'sleep\0' + b'2\0':
        parent = (path / 'stat').read_text().rsplit(') ', 1)[1].split()[1]
        return wrapper(parent)
    return False


def inspect(base, names, own):
    if os.name != 'posix':
        return {'verified': False, 'retired': []}
    try:
        base = Path(base)
        if base.resolve(strict=True) != base or base.stat().st_uid != os.getuid():
            raise ValueError('service_owner')
        config = read(base / 'service.json', 16384)
        cfg = json.loads(config)
        root = Path(cfg['root']) / 'projects'
        if root.resolve(strict=True) != root:
            raise ValueError('project_root')
        pid = int(read(base / 'service.pid', 32))
        before = process(pid)
        if before[1:] != (cfg['python'], str(base)) or cfg['server'] != str(base / 'office_server.py'):
            raise ValueError('service_identity')
        if hashlib.sha256(read(base / 'office_server.py', 2 * 1024 * 1024)).hexdigest() != cfg['sha256']['server']:
            raise ValueError('service_identity')
        command = (PROC / str(pid) / 'cmdline').read_bytes().split(b'\0')
        if str(base / 'office_server.py').encode() not in command:
            raise ValueError('service_command')
        result = subprocess.run(['tmux', 'list-panes', '-a', '-F', '#{session_name}\t#{pane_id}\t#{pane_pid}'],
                                capture_output=True, text=True, timeout=2, check=True)
        panes = {}
        for line in result.stdout.splitlines():
            parts = line.split('\t')
            if len(parts) == 3 and re.fullmatch(r'%[0-9]+', parts[1]) and parts[2].isdigit():
                panes[parts[1]] = (parts[0], int(parts[2]))
        current = panes[pane(PROC / str(pid))][0]
        if not UTILITY.fullmatch(current):
            raise ValueError('service_host_unknown')
        candidates = {name for name in names if isinstance(name, str) and UTILITY.fullmatch(name)} - {current, own}
        busy = set()
        processes = list(PROC.iterdir())
        if len(processes) > 8192:
            raise ValueError('process_budget')
        for path in processes:
            if not path.name.isdigit():
                continue
            try:
                if path.stat().st_uid != os.getuid():
                    continue
                _, executable, cwd = process(path.name)
                terminal = panes.get(pane(path))
                children = (path / 'task' / path.name / 'children').read_text().strip()
                idle_shell = terminal and terminal[1] == int(path.name) and Path(executable).name in SHELLS and not children
                if not idle_shell and not terminal_waiter(path, executable, cwd, root, candidates):
                    if terminal:
                        busy.add(terminal[0])
                    busy.update(name for name in candidates if cwd == str(root / name) or cwd.startswith(str(root / name) + '/'))
            except (FileNotFoundError, ProcessLookupError):
                continue
            except PermissionError:
                try:
                    busy.add(parent_pane(path.name, panes))
                except (FileNotFoundError, ProcessLookupError):
                    continue
        retired = []
        for name in sorted(candidates - busy):
            path = root / name
            info = path.lstat()
            if stat.S_ISDIR(info.st_mode) and info.st_uid == os.getuid() and path.resolve(strict=True) == path and empty_project(path):
                retired.append(name)
        if process(pid) != before or read(base / 'service.json', 16384) != config:
            raise ValueError('service_changed')
        return {'verified': True, 'current': current, 'retired': retired}
    except (OSError, ValueError, KeyError, TypeError, IndexError, UnicodeError, configparser.Error, subprocess.SubprocessError):
        return {'verified': False, 'retired': []}


if __name__ == '__main__':
    print(json.dumps(inspect(Path.home() / '.cache' / 'henia-office', json.loads(sys.argv[1]), sys.argv[2]), separators=(',', ':')))
