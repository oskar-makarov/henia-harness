"""The server's side of a space over ssh, without a server: what it refuses to touch."""
import importlib.util
import json
import os
from pathlib import Path
import stat
import sys
import tempfile
import types
import unittest
from unittest import mock

SOURCE = Path(__file__).resolve().parents[1] / "crates/henia-core/src"


def load(name, *files, **given):
    module = types.ModuleType(name)
    module.__dict__.update(given)
    for file in files:
        exec(compile((SOURCE / file).read_text(encoding="utf8"), file, "exec"), module.__dict__)
    return module


service = load("service", "space_service.py")
update = load("update", "office_update.py")
job = load("job", "space_update.py", "space_restart.py")
ssh = load("ssh", "ssh_space.py", service=service, update=update, job=job)


@unittest.skipUnless(sys.platform == "linux", "the server is a Linux one")
class SshSpaceTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(dir="/var/tmp")
        self.addCleanup(folder.cleanup)
        self.home = Path(os.path.realpath(folder.name)) / "home"
        self.home.mkdir(mode=0o700)
        change = mock.patch.dict(os.environ, HOME=str(self.home))
        change.start()
        self.addCleanup(change.stop)
        self.base = self.home / ssh.NAME

    def act(self, action, raw=b"", **more):
        return ssh.main({"action": action, **more}, raw)

    def test_a_folder_that_is_not_ours_is_never_removed_or_replaced(self):
        self.base.mkdir()
        (self.base / "mine.txt").write_text("keep")
        for action in ("remove", "preview", "start"):
            self.assertEqual(self.act(action), {"error": "not_installed"})
        self.assertEqual(self.act("check")["problem"], "home")
        self.assertEqual(self.act("install", trust={}, version="0.0.1"), {"error": "home"})
        # A marker of another program, and one that is a link, are no permission.
        (self.base / "install.json").write_text(json.dumps({"kind": "other", "version": "1"}))
        self.assertEqual(self.act("remove"), {"error": "not_installed"})
        (self.base / "install.json").unlink()
        real = self.home / "marker"
        real.write_text(json.dumps({"kind": ssh.KIND, "version": "1"}))
        (self.base / "install.json").symlink_to(real)
        self.assertEqual(self.act("remove"), {"error": "not_installed"})
        self.assertEqual((self.base / "mine.txt").read_text(), "keep")

    def test_a_linked_base_is_not_followed(self):
        project = self.home / "project"
        project.mkdir()
        (project / "install.json").write_text(json.dumps({"kind": ssh.KIND, "version": "1"}))
        self.base.symlink_to(project)
        self.assertEqual(self.act("remove"), {"error": "not_installed"})
        self.assertTrue((project / "install.json").exists())

    def test_removing_does_not_follow_links_out_of_the_folder(self):
        project = self.home / "project"
        project.mkdir()
        (project / "work.txt").write_text("keep")
        self.base.mkdir(mode=0o700)
        (self.base / "install.json").write_text(json.dumps({"kind": ssh.KIND, "version": "1"}))
        (self.base / "link").symlink_to(project)
        (self.base / "data" / "workspaces" / ("a" * 32)).mkdir(parents=True)
        shown = self.act("preview")
        self.assertEqual((shown["path"], shown["sessions"], shown["copies"]), (str(self.base), 0, 1))
        self.assertTrue(self.base.exists(), "a preview removes nothing")
        self.assertEqual(self.act("remove"), {"removed": True})
        self.assertEqual(sorted(p.name for p in self.home.iterdir()), ["project"])
        self.assertEqual((project / "work.txt").read_text(), "keep")

    def test_a_damaged_package_leaves_nothing(self):
        trust = {"asset_size": 3, "asset_sha256": "0" * 64}
        self.assertEqual(self.act("install", b"abc", trust=trust, version="1"), {"error": "asset_mismatch"})
        self.assertEqual(list(self.home.iterdir()), [])

    def test_a_home_others_may_write_is_refused(self):
        self.home.chmod(0o777)
        self.assertEqual(self.act("check")["problem"], "home")
        self.assertEqual(stat.S_IMODE(self.home.stat().st_mode), 0o777, "a look changes nothing")

    def test_the_core_makes_files_as_the_user_does(self):
        seen = []

        def bootstrap(*_, **__):
            mask = os.umask(0)
            os.umask(mask)
            seen.append(mask)
            return {"state": "started"}

        before = os.umask(0o077)
        try:
            with mock.patch.object(service, "bootstrap", bootstrap), mock.patch.object(ssh, "login_path", lambda: None), \
                    mock.patch.object(ssh, "USER_MASK", 0o022), mock.patch.dict(os.environ):
                self.assertEqual(ssh.start(self.base, {"port": 1}, None), "started")
            after = os.umask(0o077)
        finally:
            os.umask(before)
        self.assertEqual((seen, after), ([0o022], 0o077), "Henia's own files stay private")

    def test_the_core_gets_the_path_of_a_terminal(self):
        (self.home / ".bashrc").write_text('echo noise\ncase $- in *i*) ;; *) return;; esac\nexport PATH="$HOME/node/bin:$PATH"\n')
        (self.home / ".profile").write_text('. "$HOME/.bashrc"\n')
        with mock.patch.dict(os.environ, SHELL="/bin/bash"):
            self.assertIn(str(self.home / "node/bin"), ssh.login_path().split(":"))
        with mock.patch.dict(os.environ, SHELL="/usr/bin/fish"):
            self.assertIsNone(ssh.login_path())

    def test_only_folders_inside_the_home_are_projects(self):
        (self.home / "shop/.git").mkdir(parents=True)
        (self.home / "out").symlink_to("/etc")
        self.assertEqual(self.act("project", path="~/shop"), {"path": str(self.home / "shop"), "name": "shop"})
        self.assertEqual(self.act("project", path="shop")["name"], "shop")
        for path in ("/etc", "out", "..", "~", "$(id)", "shop/../.."):
            self.assertIn(self.act("project", path=path).get("error"), ("no_folder", "folder_outside_home"), path)
        self.assertEqual(self.act("look")["found"], [str(self.home / "shop")])


if __name__ == "__main__":
    unittest.main()
