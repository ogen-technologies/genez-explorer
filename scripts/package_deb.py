#!/usr/bin/env python3
"""Build a local Ubuntu amd64 package without root, signing keys or publication."""
import argparse
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import tempfile

from browser_release import (DESKTOP, WEBENGINE, NOTICES as PROJECT_NOTICES, PACKAGE, PROJECT, VERSION,
                             WORKSPACE, check, digest, production_contract, sbom)
from candidate import LIBS, binaries, identity
from check_public import check_file

MSE = "libgstmse-genez-1.0.so.0"
LIBDIR = Path("servo-sysroot/usr/lib/x86_64-linux-gnu")
PACKAGING = WORKSPACE / "packaging/linux"
ICON_SIZES = (16, 24, 32, 48, 64, 96, 128, 256, 512)
NOTICES = (*PROJECT_NOTICES, "gen-cypher/LICENSE",
           "engines/genez-servo/vendor/LICENSE-MPL-2.0",
           "engines/genez-servo/vendor/surfman/LICENSE-APACHE",
           "engines/genez-servo/vendor/surfman/LICENSE-MIT",
           "engines/genez-servo/vendor/surfman/LICENSE-MPL",
           "engines/genez-servo/media-backend/native-mse/COPYING.LIB",
           "apps/genez-desktop/assets/design-system/fonts/dm-sans-LICENSE",
           "apps/genez-desktop/assets/design-system/fonts/manrope-LICENSE",
           "apps/genez-desktop/assets/design-system/icons/LICENSE")


def install(source, destination, mode=0o644):
    check(source.is_file() and not source.is_symlink(), f"Missing or linked input: {source.name}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, destination)
    destination.chmod(mode)


def install_guide(name, destination):
    """Keep local anchors and translations usable offline and link to tagged sources."""
    def link(match):
        target = match.group(1)
        if target.startswith(("#", "https://", "guide.md", "guide.en.md")):
            return match.group()
        path = os.path.normpath("docs/" + target)
        if path in NOTICES:
            return f"](licenses/{path})"
        return f"]({PACKAGE['repository']}/blob/v{VERSION}/{path})"

    text = (WORKSPACE / "docs" / name).read_text()
    (destination / name).write_text(re.sub(r"\]\(([^)\s]+)\)", link, text))


def install_desktop(share):
    launcher = share / f"applications/{PROJECT}.desktop"
    install(PACKAGING / launcher.name, launcher)
    if shutil.which("desktop-file-validate"):
        subprocess.run(["desktop-file-validate", launcher], check=True)
    theme = share / "icons/hicolor"
    vector = theme / f"scalable/apps/{PROJECT}.svg"
    install(PACKAGING / vector.name, vector)
    # Render each size from the vector so small launchers retain crisp edges.
    for size in ICON_SIZES:
        target = theme / f"{size}x{size}/apps/{PROJECT}.png"
        target.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-c:v", "librsvg",
                        "-width", str(size), "-height", str(size), "-i", vector,
                        "-frames:v", "1", "-threads", "1", "-pix_fmt", "rgba",
                        "-update", "1", target], check=True)
        target.chmod(0o644)


def payload(root, build):
    base = root / "usr/lib" / PROJECT
    commands = root / "usr/bin"
    commands.mkdir(parents=True)
    programs = {}
    for name, source in binaries().items():
        programs[name] = base / name
        install(source, programs[name], 0o755)
        check(digest(programs[name]) == build["programs"][name], f"Stale {name}")
        if name != "genez-servo":
            (commands / name).symlink_to(f"../lib/{PROJECT}/{name}")
    (commands / PROJECT).symlink_to("genez")
    for name in WEBENGINE:
        install(DESKTOP / name, base / name)
        check_file(name, (base / name).read_bytes())
    library = base / LIBDIR / MSE
    install(LIBS / MSE, library)
    check(digest(library) == build["sysroot"][MSE], "Stale MSE library")
    paths = [*programs.values(), library]
    for path in paths:
        check_file(path.name, path.read_bytes())
    production_contract(programs)
    share = root / "usr/share"
    install_desktop(share)
    docs = share / "doc" / PROJECT
    for name in NOTICES:
        install(WORKSPACE / name, docs / "licenses" / name)
    for guide in ("guide.md", "guide.en.md"):
        install_guide(guide, docs)
    (docs / "copyright").write_text(
        f"{PROJECT} {VERSION}\nSources: {PACKAGE['repository']}/tree/v{VERSION}\n"
        f"Copyright (C) 2026 {PROJECT} contributors\n"
        f"Original browser code: {PACKAGE['license']}. See licenses/LICENSE.\n"
        "See licenses/THIRD_PARTY.md and the accompanying license texts.\n")
    bill = sbom()
    for name in WEBENGINE:
        bill["components"].append({"type": "file", "name": name,
                                   "hashes": [{"alg": "SHA-256", "content": digest(base / name)}]})
    for path in paths:
        bill["components"].append({"type": "file", "name": path.name,
                                   "hashes": [{"alg": "SHA-256", "content": digest(path)}]})
    (docs / "sbom.cdx.json").write_text(json.dumps(bill, indent=2) + "\n")
    return paths


def control(work, root, paths):
    # Derive ABI floors from the actual binaries. dlopen dependencies are explicit.
    debian = work / "debian"
    meta = root / "DEBIAN"
    meta.mkdir()
    template = PACKAGING / "control"
    install(template, debian / "control")
    fields = subprocess.check_output(["dpkg-shlibdeps", "-O", *(p.relative_to(work) for p in paths)],
                                     cwd=work, text=True)
    dependencies = next(line.split("=", 1)[1] for line in fields.splitlines()
                        if line.startswith("shlibs:Depends="))
    source, binary = template.read_text().split("\n\n")
    # Count the launcher symlinks themselves, not another copy of each binary.
    size = sum((p.lstat().st_size + 1023) // 1024 if p.is_file() else 1
               for p in (root / "usr").rglob("*"))
    (meta / "control").write_text(
        f"Version: {VERSION}\nHomepage: {PACKAGE['repository']}\nInstalled-Size: {size}\n"
        + source.split("\n", 1)[1] + "\n"
        + binary.replace("${shlibs:Depends}", dependencies))


def package(output):
    check(platform.machine() == "x86_64" and platform.system() == "Linux", "Expected Linux x86-64")
    build = identity()
    output.mkdir(parents=True, exist_ok=True)
    filename = f"{PROJECT}_{VERSION}_amd64.deb"
    with tempfile.TemporaryDirectory(dir=output) as tmp:
        work = Path(tmp).resolve()
        root = work / "debian" / PROJECT
        paths = payload(root, build)
        control(work, root, paths)
        archive = work / filename
        subprocess.run(["dpkg-deb", "--root-owner-group", "-Zzstd", "-z10", "--build", root, archive],
                       check=True)
        extracted = work / "verify"
        subprocess.run(["dpkg-deb", "--extract", archive, extracted], check=True)
        for path in (root / "usr").rglob("*"):
            copy = extracted / path.relative_to(root)
            if path.is_symlink():
                check(copy.is_symlink() and copy.readlink() == path.readlink()
                      and copy.resolve().is_relative_to(extracted) and copy.is_file(),
                      f"Broken command: {path.name}")
            elif path.is_file():
                check(not copy.is_symlink() and digest(copy) == digest(path)
                      and copy.stat().st_mode == path.stat().st_mode,
                      f"Damaged package file: {path.name}")
        production_contract({name: extracted / "usr/lib" / PROJECT / name for name in binaries()})
        check(identity() == build, "Build changed during packaging")
        checksum = work / f"{filename}.sha256"
        checksum.write_text(f"{digest(archive)}  {filename}\n")
        for item in (archive, checksum):
            os.replace(item, output / item.name)
    print(f"Local package (unsigned): {output / filename}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=WORKSPACE / "dist")
    args = parser.parse_args()
    os.umask(0o022)
    try:
        package(args.output)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        raise SystemExit(f"Package rejected: {error}") from error
