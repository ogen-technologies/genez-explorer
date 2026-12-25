"""Bind a qualification to the installed Linux files and the inputs used at build time."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import tempfile

from browser_release import WORKSPACE as ROOT, LOCKS, canonical, digest, production_contract

TOOLS = ROOT / ".tooling"
LIBS = TOOLS / "servo-sysroot/usr/lib/x86_64-linux-gnu"
STAMP = TOOLS / "browser-build.json"


def encode(value):
    return hashlib.sha256(canonical(value).encode()).hexdigest()


def save(path, data):
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, delete=False) as tmp:
        json.dump(data, tmp, indent=2, ensure_ascii=False, allow_nan=False)
        tmp.write("\n")
    os.replace(tmp.name, path)


def sources():
    files = [ROOT / f for f in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "LICENSE",
                                 "scripts/build-browser.sh", "scripts/browser-env.sh",
                                 "scripts/prepare_browser.py", "scripts/dev-local.sh")]
    for directory in ("apps", "crates", "engines/genez-servo", "gen-cypher", "vendor", ".cargo"):
        for base, dirs, names in os.walk(ROOT / directory):
            dirs[:] = [d for d in dirs if d not in ("target", ".git", "__pycache__", ".venv", ".tooling")]
            files.extend(Path(base) / f for f in names if not f.endswith((".log", ".pyc")))
    return encode({str(f.relative_to(ROOT)): digest(f) for f in files})


def binaries():
    return {"genez": ROOT / "target/debug/genez",
            "genez-inspect": ROOT / "target/debug/genez-inspect",
            "genez-servo": TOOLS / "servo-target/debug/genez-servo"}


def installed():
    libraries = {p.name: digest(p) for p in LIBS.glob("*.so*") if p.is_file()}
    if "libgstmse-genez-1.0.so.0" not in libraries:
        raise ValueError("Bibliothèque MSE absente")
    return {"programs": {name: digest(path) for name, path in binaries().items()},
            "sysroot": libraries, "sources": sources(),
            "locks": {name: digest(ROOT / name) for name in LOCKS}}


def identity():
    build = installed()
    if not STAMP.is_file() or json.loads(STAMP.read_text()) != build:
        raise ValueError("Compilation absente ou incohérente. Relancer sh scripts/build-browser.sh")
    # Changing a quality control invalidates previous results without making Cargo rebuild.
    files = [ROOT / "deny.toml", ROOT / "scripts/qualification_fixture.html",
             *(ROOT / "scripts").glob("*.py")]
    build["qualification"] = encode({f.name: digest(f) for f in files})
    return build


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--record", metavar="SOURCE_DIGEST")
    parser.add_argument("--check-programs", type=Path, nargs=2, metavar=("HOST", "ENGINE"))
    args = parser.parse_args()
    if args.check_programs:
        host, engine = args.check_programs
        print(production_contract({"genez": host / "genez", "genez-inspect": host / "genez-inspect",
                                   "genez-servo": engine / "genez-servo"}))
        return
    if args.record is None:
        print(sources())
        return
    build = installed()
    if build["sources"] != args.record:
        raise SystemExit("Sources modifiées pendant la compilation. Relancer la construction.")
    contract = production_contract(binaries())
    save(STAMP, build)
    print(f"Installation vérifiée · {contract}")


if __name__ == "__main__":
    main()
