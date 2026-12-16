import os
import subprocess
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from migrations import check


class MigrationHistory(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.steps = self.root / "migrations"
        self.steps.mkdir()
        self.sql = self.steps / "v001_create.sql"
        self.rust = self.steps / "v002_update.rs"
        self.index = self.steps / "mod.rs"
        self.sql.write_text("CREATE TABLE books(title TEXT);")
        self.rust.write_text("// original Rust")
        check(self.steps, append=True)

    def test_append_only(self):
        check(self.steps)
        new = self.steps / "v003_add.sql"
        new.write_text("ALTER TABLE books ADD COLUMN year INTEGER;")
        with self.assertRaisesRegex(ValueError, "--append"):
            check(self.steps)
        check(self.steps, append=True)
        check(self.steps)
        new.unlink()
        with self.assertRaisesRegex(ValueError, "migration 3"):
            check(self.steps, append=True)

    def test_edits_are_rejected_even_in_append_mode(self):
        original = self.index.read_bytes()
        for path in (self.sql, self.rust):
            contents = path.read_bytes()
            path.write_bytes(contents + b" ")
            for mode in (False, True):
                with self.assertRaisesRegex(ValueError, "changed"):
                    check(self.steps, append=mode)
            self.assertEqual(original, self.index.read_bytes())
            path.write_bytes(contents)

    def test_reorder_and_duplicate_version(self):
        self.sql.rename(self.steps / "v002_create.sql")
        with self.assertRaisesRegex(ValueError, "expected version 1"):
            check(self.steps)
        self.rust.rename(self.steps / "v001_update.rs")
        with self.assertRaisesRegex(ValueError, "migration 1"):
            check(self.steps)
        (self.steps / "v001_duplicate.sql").touch()
        with self.assertRaisesRegex(ValueError, "expected version 2"):
            check(self.steps)

    def test_index_cannot_be_reordered_or_relocked_against_a_release(self):
        # Do not inherit the caller's working tree or index when run from a hook.
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        env["GIT_CONFIG_GLOBAL"] = os.devnull
        with patch.dict(os.environ, env, clear=True):
            self.check_released_tree()

    def check_released_tree(self):
        def git(*args):
            return subprocess.check_output(["git", *args], cwd=self.root, text=True).strip()

        git("init", "-q")
        git("add", "migrations")
        base = git("write-tree")
        (self.steps / "v003_more.sql").write_text("SELECT 1;")
        check(self.steps, append=True, base=base)
        check(self.steps, base=base)
        lines = self.index.read_text().splitlines(keepends=True)
        lines[-3], lines[-2] = lines[-2], lines[-3]
        self.index.write_text("".join(lines))
        with self.assertRaises(ValueError):
            check(self.steps)

        self.index.unlink()
        self.rust.write_text("// changed Rust")
        check(self.steps, append=True)
        check(self.steps)
        with self.assertRaisesRegex(ValueError, "migration 2"):
            check(self.steps, base=base)


if __name__ == "__main__":
    unittest.main()
