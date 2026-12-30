import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SOURCE = Path(__file__).resolve().parents[1] / 'crates/henia-core/src/connection_projects.py'
spec = importlib.util.spec_from_file_location('connection_projects', SOURCE)
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)


@unittest.skipUnless(os.name == 'posix', 'Office process ownership requires POSIX')
class ConnectionProjectsTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='henia-connection-projects-')
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.base = self.root / 'service'
        self.base.mkdir(mode=0o700)
        self.projects = self.root / 'projects'
        self.projects.mkdir()
        self.proc = self.root / 'proc'
        self.proc.mkdir()
        self.current = 'henia-office-service-' + 'a' * 32
        self.old = 'henia-office-service-' + 'b' * 32
        self.own = 'henia-connect-' + 'c' * 32
        for name in [self.current, self.old, self.own, 'user-project']:
            (self.projects / name).mkdir()
        server = b'fixture server'
        (self.base / 'office_server.py').write_bytes(server)
        self.cfg = {'root': str(self.root), 'python': '/usr/bin/python3.12',
                    'server': str(self.base / 'office_server.py'),
                    'sha256': {'server': hashlib.sha256(server).hexdigest()}}
        (self.base / 'service.json').write_text(json.dumps(self.cfg))
        (self.base / 'service.pid').write_text('41')
        self.process(41, '/usr/bin/python3.12', self.base, '%1', '42')
        (self.proc / '41/cmdline').write_bytes(b'/usr/bin/python3.12\0' + str(self.base / 'office_server.py').encode() + b'\0')
        self.process(42, '/fixture/henia-core', self.root, '%1')
        self.process(51, '/bin/bash', self.projects / self.current, '%1')
        self.process(52, '/bin/bash', self.projects / self.old, '%2')
        self.addCleanup(patch.stopall)
        patch.object(module, 'PROC', self.proc).start()
        patch.object(module.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0,
            f'{self.current}\t%1\t51\n{self.old}\t%2\t52\n', '')).start()

    def process(self, pid, executable, cwd, pane, children=''):
        root = self.proc / str(pid)
        root.mkdir()
        (root / 'stat').write_text(f'{pid} (fixture) S ' + '0 ' * 18 + '1234')
        (root / 'exe').symlink_to(executable)
        (root / 'cwd').symlink_to(cwd)
        (root / 'environ').write_bytes(b'SECRET=never-return-this\0TMUX_PANE=' + pane.encode() + b'\0')
        task = root / 'task' / str(pid)
        task.mkdir(parents=True)
        (task / 'children').write_text(children)

    def inspect(self):
        result = module.inspect(self.base, [self.current, self.old, self.own, 'user-project'], self.own)
        self.assertNotIn('never-return-this', json.dumps(result))
        self.assertTrue((self.projects / self.current).is_dir())
        self.assertTrue((self.projects / 'user-project').is_dir())
        return result

    def test_only_empty_idle_previous_utility_is_selected(self):
        self.assertEqual(self.inspect(), {'verified': True, 'current': self.current, 'retired': [self.old]})
        self.assertTrue((self.projects / self.old).is_dir())

    def test_active_orphan_using_old_pane_is_preserved(self):
        self.process(61, '/usr/bin/node', self.root, '%2')
        self.assertEqual(self.inspect()['retired'], [])

    def protected(self, parent):
        """A process of the same user whose exe, cwd and environment may not be read."""
        self.process(80, '/usr/bin/ssh-agent', self.root, '%2')
        (self.proc / '80/stat').write_text(f'80 (fixture) S {parent} ' + '0 ' * 17 + '1234')
        real = os.readlink

        def readlink(path, *args, **kwargs):
            if str(path).startswith(str(self.proc / '80')):
                raise PermissionError(13, 'Permission denied')
            return real(path, *args, **kwargs)
        patch.object(module.os, 'readlink', side_effect=readlink).start()

    def test_protected_background_process_does_not_stop_the_cleanup(self):
        self.protected(1)
        self.assertEqual(self.inspect(), {'verified': True, 'current': self.current, 'retired': [self.old]})

    def test_protected_process_of_the_module_does_not_stop_the_cleanup(self):
        self.protected(42)
        self.assertEqual(self.inspect()['retired'], [self.old])

    def test_protected_process_in_an_old_terminal_keeps_its_project(self):
        self.protected(52)
        self.assertEqual(self.inspect(), {'verified': True, 'current': self.current, 'retired': []})

    def platform_waiter(self):
        path = self.projects / self.old
        self.process(70, '/usr/bin/dash', path, '', '71')
        command = f'tmux new-session -d -s {self.old} -c {path}; while tmux has-session -t {self.old} 2>/dev/null; do sleep 2; done'
        (self.proc / '70/cmdline').write_bytes(b'/bin/sh\0-c\0' + command.encode() + b'\0')
        self.process(71, '/usr/bin/sleep', path, '')
        (self.proc / '71/cmdline').write_bytes(b'sleep\0' + b'2\0')
        (self.proc / '71/stat').write_text('71 (fixture) S 70 ' + '0 ' * 17 + '1234')

    def test_exact_platform_terminal_waiter_does_not_keep_old_utility(self):
        self.platform_waiter()
        self.assertEqual(self.inspect()['retired'], [self.old])

    def test_modified_waiter_or_working_child_keeps_old_utility(self):
        self.platform_waiter()
        (self.proc / '71/cmdline').write_bytes(b'sleep\0' + b'600\0')
        self.assertEqual(self.inspect()['retired'], [])

    def test_user_files_in_utility_are_preserved(self):
        (self.projects / self.old / 'README.md').write_text('user work')
        self.assertEqual(self.inspect()['retired'], [])

    def test_pristine_platform_git_init_is_selected(self):
        subprocess.check_call(['git', 'init', '-q', str(self.projects / self.old)])
        self.assertEqual(self.inspect()['retired'], [self.old])

    def test_git_objects_or_remotes_are_preserved(self):
        path = self.projects / self.old
        subprocess.check_call(['git', 'init', '-q', str(path)])
        (path / '.git/objects/ab').mkdir()
        (path / '.git/objects/ab/user-history').write_text('retained')
        self.assertEqual(self.inspect()['retired'], [])

    def test_symlink_project_is_preserved(self):
        path = self.projects / self.old
        path.rmdir()
        path.symlink_to(self.projects / 'user-project')
        self.assertEqual(self.inspect()['retired'], [])

    def test_unknown_current_runtime_preserves_everything(self):
        (self.proc / '41/environ').write_bytes(b'TMUX_PANE=%999\0')
        self.assertEqual(self.inspect(), {'verified': False, 'retired': []})

    def test_reused_service_pid_preserves_everything(self):
        (self.proc / '41/exe').unlink()
        (self.proc / '41/exe').symlink_to('/usr/bin/sleep')
        self.assertEqual(self.inspect(), {'verified': False, 'retired': []})


if __name__ == '__main__':
    unittest.main()
