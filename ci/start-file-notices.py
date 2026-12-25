#!/usr/bin/env python3
"""Prints the notices of the C start files this Debian or Ubuntu system's `cc` links into a program: the copyright files of
the packages that own them, and the common licences those point to. The same text as `ci/notices.py start-files` of wolf-lang.
Exit 1, naming the cause, when an owner cannot be named."""
import os
from pathlib import Path
import re
import subprocess
import sys

BAR = "=" * 100 + "\n"


def run(*argv):
    r = subprocess.run(argv, capture_output=True, text=True)
    if r.returncode:
        sys.exit(f'start-file-notices: `{" ".join(argv)}` failed: {(r.stderr or r.stdout).strip()}')
    return r.stdout.strip()


def main():
    owners = {}
    for name in ("Scrt1.o", "crti.o", "crtbeginS.o", "crtendS.o", "crtn.o"):
        path = run("cc", f"-print-file-name={name}")
        if not os.path.isabs(path):
            sys.exit(f"start-file-notices: cc finds no {name}")
        owners.setdefault(run("dpkg", "-S", os.path.realpath(path)).split(":")[0], []).append(name)
    print("NOTICES FOR THE C START FILES\n\n"
          "The programs in this archive contain these objects of the system they were linked on, and may contain code from two static\n"
          "libraries of the same packages, libgcc.a and libc_nonshared.a. glibc itself and libgcc_s are loaded from the running system\n"
          "and are not included.\n")
    texts, names, same = [], set(), {}
    for package, objects in sorted(owners.items()):
        version = run("dpkg-query", "-W", "-f=${Version}", package)
        print(f'  {package} {version}: {", ".join(objects)}')
        texts.append((f"{package} {version}, its copyright file", Path(f"/usr/share/doc/{package}/copyright").read_text(errors="replace")))
        names |= set(re.findall(r"/usr/share/common-licenses/([A-Za-z0-9.-]*[A-Za-z0-9])", texts[-1][1]))
    for name in sorted(names):  # GPL and GPL-3 are one text under two names
        same.setdefault(Path("/usr/share/common-licenses", name).read_text(errors="replace"), []).append(name)
    texts += [(f'the common licence {" = ".join(n)}', text) for text, n in same.items()]
    for title, text in texts:
        print(f"\n{BAR}{title}\n{BAR}{text.rstrip()}")


if __name__ == "__main__":
    main()
