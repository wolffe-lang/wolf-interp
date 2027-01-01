#!/usr/bin/env python3
"""lupin's third-party notices refuse to go stale or missing (ci/notices.py): offline, no build."""
import io
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile

try:
    import tomllib
except ModuleNotFoundError:  # Python 3.10, on the Ubuntu 22.04 images that build the Linux archives
    tomllib = None

ROOT = Path(__file__).resolve().parents[1]
FILES = ["Cargo.lock", "rust-toolchain.toml", "ci/notices/THIRD-PARTY-NOTICES", "ci/notices/pins.json"]
NOTICES, START = "THIRD-PARTY-NOTICES", "START-FILE-NOTICES"
GNU, MUSL, MAC, WINDOWS = ("x86_64-unknown-linux-gnu", "x86_64-unknown-linux-musl", "aarch64-apple-darwin", "x86_64-pc-windows-msvc")


def tool(*args):
    r = subprocess.run([sys.executable, "-I", str(ROOT / "ci/notices.py"), *map(str, args)], capture_output=True, text=True)
    return r.returncode, r.stdout + r.stderr


class Case(unittest.TestCase):
    def setUp(self):
        t = tempfile.TemporaryDirectory(prefix="lupin-notices-")
        self.addCleanup(t.cleanup)
        self.dir = Path(t.name)

    def refused(self, got, word):
        self.assertEqual(got[0], 1, got[1])
        self.assertIn("REFUSED", got[1])
        self.assertIn(word, got[1])

    def passed(self, got):
        self.assertEqual(got[0], 0, got[1])
        self.assertIn("PASS", got[1])


class Stale(Case):
    def copy(self, name=None, old="", new=""):
        root = self.dir / "repo"
        for f in FILES:
            (root / f).parent.mkdir(parents=True, exist_ok=True)
            data = (ROOT / f).read_bytes()
            if f == name:
                self.assertTrue(old.encode() in data, old)
                data = data.replace(old.encode(), new.encode(), 1)
            (root / f).write_bytes(data)
        return root

    def version(self, crate):
        text = (ROOT / "Cargo.lock").read_text()
        block = next(b for b in text.split("\n\n") if f'name = "{crate}"\n' in b)
        return block, re.sub(r'(?m)^version = ".*"$', 'version = "9.9.9"', block)

    def test_the_committed_notices_are_current(self):
        self.passed(tool("check"))

    def test_a_dependency_change_refuses(self):
        self.refused(tool("--root", self.copy("Cargo.lock", *self.version("rustyline")), "check"), "rustyline 9.9.9")

    def test_a_rust_version_change_refuses(self):
        self.refused(tool("--root", self.copy("rust-toolchain.toml", 'channel = "1.97.1"', 'channel = "1.98.0"'), "check"), "1.98.0")

    def test_a_release_bump_passes(self):
        self.passed(tool("--root", self.copy("Cargo.lock", *self.version("wolf-interp")), "check"))

    def test_an_edited_text_refuses(self):
        self.refused(tool("--root", self.copy("ci/notices/" + NOTICES, "Permission is hereby granted", "Permission is hereby GRANTED"), "check"), NOTICES)

    def test_it_needs_no_python_newer_than_the_build_images(self):
        """The Linux archives are checked on Ubuntu 22.04, whose Python 3.10 has no tomllib."""
        run = ("import runpy, sys; sys.modules['tomllib'] = None; sys.argv = [sys.argv[1], 'check']; "
               "runpy.run_path(sys.argv[0], run_name='__main__')")
        r = subprocess.run([sys.executable, "-I", "-c", run, str(ROOT / "ci/notices.py")], capture_output=True, text=True)
        self.passed((r.returncode, r.stdout + r.stderr))

    @unittest.skipUnless(tomllib, "Python 3.11 or later has the reader to compare with")
    def test_it_reads_the_lockfile_as_tomllib_does(self):
        text = (ROOT / "Cargo.lock").read_text()
        want = [{"name": p["name"], "version": p["version"], "dependencies": p.get("dependencies", []),
                 **({"checksum": p["checksum"]} if "checksum" in p else {})} for p in tomllib.loads(text)["package"]]
        self.assertGreater(len(want), 60)
        self.assertEqual(list(runpy.run_path(str(ROOT / "ci/notices.py"))["locked"](text)), want)

    @unittest.skipUnless(tomllib, "Python 3.11 or later reads the manifest")
    def test_every_linked_part_is_named(self):
        text = (ROOT / "ci/notices" / NOTICES).read_text(errors="replace")
        direct = tomllib.loads((ROOT / "Cargo.toml").read_text())
        names = [*direct["dependencies"], *(n for t in direct["target"].values() for n in t.get("dependencies", {}))]
        self.assertGreater(len(names), 4)
        # The last six are inside Rust's standard library, and Rust's own notice file does not name them.
        for n in names + ["musl", "LLVM libunwind", "addr2line", "object", "memchr", "miniz_oxide", "adler2", "compiler_builtins"]:
            self.assertTrue(re.search(r"(?m)^  %s \S+: " % re.escape(n), text), n)


class Archives(Case):
    def pack(self, target, **change):
        stem = f"lupin-9.9.9-{target}"
        files = {"lupin": b"program", NOTICES: (ROOT / "ci/notices" / NOTICES).read_bytes()}
        if target == GNU:
            files[START] = b"NOTICES FOR THE C START FILES\nScrt1.o\n"
        files.update({k.replace("_", "-"): v for k, v in change.items()})
        files = {k: v for k, v in files.items() if v is not None}
        if target == WINDOWS:
            p = self.dir / f"{stem}.zip"
            with zipfile.ZipFile(p, "w") as z:
                for n, d in files.items():
                    z.writestr(f"{stem}/{n}", d)
            return p
        p = self.dir / f"{stem}.tar.gz"
        with tarfile.open(p, "w:gz") as t:
            for n, d in files.items():
                i = tarfile.TarInfo(f"{stem}/{n}")
                i.size = len(d)
                t.addfile(i, io.BytesIO(d))
        return p

    def test_complete_archives_pass(self):
        for target in (GNU, MUSL, MAC, WINDOWS):
            self.passed(tool("archive", self.pack(target)))

    def test_an_archive_without_its_notices_refuses(self):
        for target in (GNU, MUSL, MAC, WINDOWS):
            self.refused(tool("archive", self.pack(target, THIRD_PARTY_NOTICES=None)), NOTICES)
        self.refused(tool("archive", self.pack(GNU, START_FILE_NOTICES=None)), START)

    def test_an_archive_with_other_notices_refuses(self):
        self.refused(tool("archive", self.pack(MAC, THIRD_PARTY_NOTICES=b"something else\n")), NOTICES)

    def test_the_release_step_packs_what_the_check_wants(self):
        """The workflow's own `build archive` step, run on a stand-in build for each kind of target."""
        text = (ROOT / ".github/workflows/release.yml").read_text()
        step = text.split("      - name: build archive\n", 1)[1].split("        run: |\n", 1)[1]
        lines = []
        for line in step.splitlines():
            if line and not line.startswith("          "):
                break
            lines.append(line[10:])
        for target, system in ((GNU, "Linux"), (MUSL, "Linux"), (MAC, "macOS")):
            work = self.dir / target
            (work / "target" / target / "release").mkdir(parents=True)
            (work / "target" / target / "release/lupin").write_bytes(b"program")
            for f in ("README.md", "LICENSE", "CHANGELOG.md", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml"):
                shutil.copy(ROOT / f, work / f)
            shutil.copytree(ROOT / "ci", work / "ci")
            # A stand-in for the one part that needs the build image: the start files' own packages.
            (work / "ci/start-file-notices.py").write_text('print("NOTICES FOR THE C START FILES\\nScrt1.o")\n')
            r = subprocess.run(["bash", "-c", "\n".join(lines)], cwd=work, capture_output=True, text=True,
                               env=dict(os.environ, TARGET=target, RUNNER_OS=system, GITHUB_OUTPUT=str(work / "output")))
            self.assertEqual(r.returncode, 0, r.stderr[-800:])
            archive = work / re.search(r"^archive=(.+)$", (work / "output").read_text(), re.M).group(1)
            self.passed(tool("archive", archive))
            self.assertIn("notices: PASS archive", r.stdout)

    def test_the_bare_windows_program_travels_with_its_notices(self):
        upload = (ROOT / ".github/workflows/release.yml").read_text().split("      - name: upload to the release\n", 1)[1]
        self.assertIn('assets+=("target/dist/lupin.exe" "target/dist/lupin.exe-THIRD-PARTY-NOTICES.txt")', upload)

    @unittest.skipUnless(shutil.which("dpkg"), "only a Debian or Ubuntu system can name the owners of its start files")
    def test_the_build_images_start_files_are_named(self):
        r = subprocess.run([sys.executable, "-I", str(ROOT / "ci/start-file-notices.py")], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)
        for word in ("Scrt1.o", "crtbeginS.o", "libc6-dev", "RUNTIME LIBRARY EXCEPTION"):
            self.assertIn(word, r.stdout)


if __name__ == "__main__":
    unittest.main(verbosity=2)
