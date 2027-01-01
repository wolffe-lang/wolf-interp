#!/usr/bin/env python3
"""ci/notices.py: the third-party notices lupin's release archives ship.

    ci/notices.py [--root DIR] check          the committed notices against Cargo.lock and rust-toolchain.toml; offline
    ci/notices.py [--root DIR] archive FILE   a release archive carries them, and on Linux the C start files' own; offline
    ci/notices.py [--root DIR] write WOLF_LANG
                                              regenerate; needs the network, cargo and a checkout of wolf-lang

lupin contains Rust's standard library, the crates in its lockfile and, in the static musl archive, musl and the unwinder.
ci/notices/THIRD-PARTY-NOTICES lists them with every licence file each one ships. ci/notices/pins.json holds what it was made
from: the Rust version, the lockfile's crates.io packages lupin reaches, and the file's own digest. A release of lupin itself
moves none of them.

`write` borrows wolf-lang's ci/notices.py: that tool reads crates and renders the file, and its committed notices already hold
the parts of Rust's standard library, including the six that Rust's own notice file does not name.

Prints one PASS line, or a REFUSED line for each problem and exits 1."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import sys
import tarfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
HERE, NOTICES, START = "ci/notices", "THIRD-PARTY-NOTICES", "START-FILE-NOTICES"
PACKAGE = "wolf-interp"
MUSL_TARGET = "x86_64-unknown-linux-musl"
INTRO = """THIRD-PARTY NOTICES FOR LUPIN

lupin contains the parts listed here, each under its own licence: Rust's standard library, the crates lupin depends on (those
linked on any host it is released for) and, in the static musl archive alone, musl, the unwinder and GCC's start files. Every
licence file a part ships is reproduced below; each distinct text appears once, with the parts it belongs to.
"""
MUSL_COPYRIGHT = ("wolffe-lang/ligature", "link-bundle-wolf-0.2.38", "bundle/notices/LICENSES/musl/COPYRIGHT",
                  "f9bc4423732350eb0b3f7ed7e91d530298476f8fec0c6c427a1c04ade22655af")
GCC = [("gcc-mirror/gcc", "releases/gcc-9.4.0", "COPYING.RUNTIME", "9d6b43ce4d8de0c878bf16b54d8e7a10d9bd42b75178153e3af6a815bdc90f74"),
       ("gcc-mirror/gcc", "releases/gcc-9.4.0", "COPYING3", "8ceb4b9ee5adedde47b31e975c1d90c73ad27b6b165a1dcd80c7c545eb65b903")]
BOOST = ("spdx/license-list-data", "v3.25.0", "text/BSL-1.0.txt", "84c6ef3ea9e3254a54d0acf5d3e0c61ae011b8fef7dd6940591cf060e6380a8f")


class Refused(Exception):
    pass


def locked(text):
    """Cargo.lock's packages. Cargo writes that file in one fixed form; tomllib needs Python 3.11, and the Ubuntu 22.04 images
    that build the Linux archives have 3.10."""
    for block in text.split("[[package]]\n")[1:]:
        block = block.split("\n\n")[0]
        yield {**dict(re.findall(r'(?m)^(name|version|checksum) = "([^"]*)"$', block)),
               "dependencies": re.findall(r'(?m)^ "([^"]+)",$', block)}


def pins(root):
    """The Rust version, and the crates.io packages lupin reaches in the lockfile (test-only ones too: it does not tell)."""
    by_name = {}
    for p in locked((root / "Cargo.lock").read_text()):
        by_name.setdefault(p["name"], []).append(p)
    seen, stack = {}, [PACKAGE]
    while stack:
        name, _, version = stack.pop().partition(" ")
        for p in by_name[name]:
            if p["version"] == version.split(" ")[0] or not version:
                if (name, p["version"]) not in seen:
                    seen[name, p["version"]] = p.get("checksum")
                    stack += p["dependencies"]
    return {"rust": re.search(r'(?m)^channel = "([^"]+)"', (root / "rust-toolchain.toml").read_text())[1],
            "crates": sorted(f"{n} {v} {c}" for (n, v), c in seen.items() if c)}


def check(root):
    was, now, bad = json.loads((root / HERE / "pins.json").read_text()), pins(root), []
    if now["rust"] != was["rust"]:
        bad.append(f'rust-toolchain.toml says {now["rust"]}, the notices are of Rust {was["rust"]}')
    bad += [f"the lockfile now holds {c}, which the notices were not made from" for c in now["crates"] if c not in was["crates"]]
    bad += [f"the lockfile no longer holds {c}, which the notices were made from" for c in was["crates"] if c not in now["crates"]]
    data = (root / HERE / NOTICES).read_bytes()
    if hashlib.sha256(data).hexdigest() != was["sha256"]:
        bad.append(f"{NOTICES} is not the file pins.json records")
    if bad:
        raise Refused(*bad, "regenerate with `python3 ci/notices.py write WOLF_LANG` and review the difference")
    return f'{len(now["crates"])} locked crates, Rust {now["rust"]}'


def archive(root, path):
    check(root)
    stem = path.name.removesuffix(".zip").removesuffix(".tar.gz")
    if path.suffix == ".zip":
        with zipfile.ZipFile(path) as z:
            held = {n.replace("\\", "/"): z.read(n) for n in z.namelist() if n.endswith("-NOTICES")}
    else:
        with tarfile.open(path) as t:
            held = {m.name: t.extractfile(m).read() for m in t.getmembers() if m.isfile() and m.name.endswith("-NOTICES")}
    bad = []
    if f"{stem}/{NOTICES}" not in held:
        bad.append(f"{path.name} holds no {NOTICES}")
    elif held[f"{stem}/{NOTICES}"] != (root / HERE / NOTICES).read_bytes():
        bad.append(f"{path.name}: its {NOTICES} is not the committed one")
    if stem.endswith("-linux-gnu") and b"Scrt1.o" not in held.get(f"{stem}/{START}", b""):
        bad.append(f"{path.name} holds no {START}")
    if bad:
        raise Refused(*bad)
    return path.name


def write(root, wolf):
    spec = importlib.util.spec_from_file_location("wolf_notices", wolf / "ci/notices.py")
    n = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(n)
    n.check(wolf)

    def text(repo, rev, path, sha=None):
        data = n.fetch(f"https://raw.githubusercontent.com/{repo}/{rev}/{path}")
        if sha and n.sha(data) != sha:
            raise Refused(f"{repo} {path} is {n.sha(data)}, not {sha}")
        return data
    now, parts, w = pins(root), n.load(wolf), n.Writer()
    if now["rust"] != parts["rust"]["version"]:
        raise Refused(f'lupin builds with Rust {now["rust"]}, that wolf-lang with {parts["rust"]["version"]}')
    # Rust's parts of wolf's runtime, without the crates wolf's runtime adds itself.
    own = {tuple(line.split(" ")[:2]) for line in parts["pins"]["wolf_rt"]}
    std = [p for p in parts["runtime"] if (p["name"], p["version"]) not in own]
    w.texts.update(n.texts_of((wolf / n.NOTICES / n.RUNTIME_FILE).read_bytes()))
    llvm = next(p["source"].split(" ")[-1] for p in std if p["name"] == "LLVM compiler-rt")
    docs = Path(n.run("rustc", "--print", "sysroot", cwd=root)) / "share/doc/rust/licenses"
    standard = {i: (docs / f"{i}.txt").read_bytes() for i in ("MIT", "Apache-2.0", "LLVM-exception", "BSD-2-Clause", "Unicode-3.0")}
    standard["BSL-1.0"] = text(*BOOST)
    toolchain = f"Rust's {MUSL_TARGET} toolchain (musl archive only)"
    static = [
        w.part("musl", "1.2.5", "MIT, with the notices its file names", toolchain, [("COPYRIGHT", text(*MUSL_COPYRIGHT))]),
        w.part("LLVM libunwind", llvm[:12], "Apache-2.0 WITH LLVM-exception, with the older terms its file keeps",
               f"rust-lang/llvm-project, commit {llvm} (musl archive only)",
               [("libunwind/LICENSE.TXT", text("rust-lang/llvm-project", llvm, "libunwind/LICENSE.TXT"))]),
        w.part("GCC start files", "9.4.0", "GPL-3.0-or-later WITH GCC-exception-3.1", toolchain, [(g[2], text(*g)) for g in GCC]),
    ]
    checksums = {tuple(c.split(" ")[:2]): c.split(" ")[2] for c in now["crates"]}
    n.SHIPPED = (PACKAGE,)
    linked = sorted(set().union(*(n.linked_crates(root, h) for h in (*n.HOSTS, MUSL_TARGET))))
    crates = [w.crate(name, version, checksums[name, version], standard) for name, version in linked]
    n.INTRO[NOTICES] = INTRO
    data = n.render(NOTICES, std + static + crates, w.texts)
    (root / HERE / NOTICES).write_bytes(data)
    (root / HERE / "pins.json").write_text(json.dumps({**now, "sha256": n.sha(data)}, indent=1) + "\n")
    return f"{len(std)} parts of Rust's library, {len(static)} of the musl toolchain, {len(crates)} crates; {check(root)}"


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--root", type=Path, default=ROOT)
    ap.add_argument("action", choices=["check", "archive", "write"])
    ap.add_argument("path", nargs="?", type=Path)
    a = ap.parse_args()
    if (a.action == "check") != (a.path is None):
        ap.error(f"{a.action} takes {'no path' if a.path else 'a path'}")
    try:
        done = check(a.root) if a.action == "check" else {"archive": archive, "write": write}[a.action](a.root, a.path)
    except Exception as e:  # whatever went wrong, no archive passes
        for line in e.args if isinstance(e, Refused) else [f"{type(e).__name__}: {e}"]:
            print(f"notices: REFUSED {line}")
        return 1
    print(f"notices: PASS {a.action}: {done}")
    return 0


if __name__ == "__main__":
    sys.dont_write_bytecode = True
    sys.exit(main())
