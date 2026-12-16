import os
import runpy
import subprocess
import sys
import tarfile
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from migrations import CHECKER

check = runpy.run_path(str(CHECKER))["check"]


class PackagedChecker(unittest.TestCase):
    def test_archive_ships_a_standalone_checker_and_matching_example(self):
        with tempfile.TemporaryDirectory() as tmp:
            subprocess.run(
                ["cargo", "package", "--locked", "--allow-dirty", "--no-verify",
                 "-p", "whit-sqlite", "--target-dir", tmp],
                cwd=CHECKER.parent.parent, check=True,
            )
            archive, = (Path(tmp) / "package").glob("whit-sqlite-*.crate")
            script = Path(tmp) / "migrations.py"
            steps = Path(tmp) / "steps"
            steps.mkdir()
            with tarfile.open(archive) as package:
                script.write_bytes(package.extractfile(f"{archive.stem}/tools/migrations.py").read())
                self.assertEqual(script.read_bytes(), CHECKER.read_bytes())
                for member in package.getmembers():
                    path = Path(member.name)
                    if member.isfile() and path.parent == Path(archive.stem) / "examples/upgrade/migrations":
                        (steps / path.name).write_bytes(package.extractfile(member).read())
            subprocess.run([sys.executable, "-I", script, steps], cwd=tmp, check=True)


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

    def test_misnamed_steps_are_not_silently_omitted(self):
        (self.steps / "README.md").touch()
        (self.steps / ".gitattributes").touch()
        check(self.steps)
        original = self.index.read_bytes()
        for name in ("v003_year.SQL", "v003_isbn.sql.txt", "v003_fill.RS", "v003_fill"):
            path = self.steps / name
            path.touch()
            for mode in (False, True):
                with self.subTest(name=name, append=mode):
                    with self.assertRaisesRegex(ValueError, "v003_"):
                        check(self.steps, append=mode)
                    self.assertEqual(original, self.index.read_bytes())
            path.unlink()

    def test_rustfmt_preserves_steps_and_index_across_editions(self):
        # Imports change order in 2024. Lexical module order puts v10 before v1.
        self.sql.unlink()
        self.rust.unlink()
        self.index.unlink()
        for n in range(1, 11):
            (self.steps / f"v{n}_step.rs").write_text(
                "use whit_sqlite::{rusqlite::params, Result, Session};\n"
            )
        (self.steps / ("v11_" + "long_" * 16 + "name.sql")).touch()
        check(self.steps, append=True)
        (self.root / "lib.rs").write_text("mod migrations;\n")
        for edition in ("2021", "2024"):
            with self.subTest(edition=edition):
                result = subprocess.run(
                    ["rustfmt", "--edition", edition, "--check", "lib.rs"],
                    cwd=self.root, capture_output=True, text=True,
                )
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                check(self.steps)

    def test_upgrade_requires_the_exact_old_index_and_unchanged_steps(self):
        current = self.index.read_text()
        marker = "#[rustfmt::skip]\n"
        self.index.write_text(current.replace(marker, "", 1))
        with self.assertRaisesRegex(ValueError, "edited"):
            check(self.steps, append=True)
        legacy = current.replace(marker, "")
        self.index.write_text(legacy)
        with self.assertRaisesRegex(ValueError, "--append"):
            check(self.steps)
        self.assertEqual(self.index.read_text(), legacy)
        source = self.rust.read_bytes()
        self.rust.write_bytes(source + b" ")
        with self.assertRaisesRegex(ValueError, "migration 2"):
            check(self.steps, append=True)
        self.assertEqual(self.index.read_text(), legacy)
        self.rust.write_bytes(source)
        check(self.steps, append=True)
        self.assertEqual(self.index.read_text(), current)
        self.assertEqual(self.rust.read_bytes(), source)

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
        # A release made before the formatter attributes must remain usable as a base.
        self.index.write_text(self.index.read_text().replace("#[rustfmt::skip]\n", ""))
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
