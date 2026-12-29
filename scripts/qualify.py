#!/usr/bin/env python3
"""Qualification locale de Genez sous Ubuntu 26.04, sans publication."""
import argparse
import json
import math
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import tempfile
import time

import endurance
from browser_release import WORKSPACE as ROOT, digest, production_contract, sbom
from candidate import binaries, encode, identity, save
from qualification_checks import Checks, TOOLS, validate_checks

OUT = TOOLS / "qualification"
CONFIGS = endurance.CONFIGS
REQUIRED = ("regression", "audit", "review", *(f"endurance-{c}" for c in CONFIGS),
            *(f"hardware-{c}" for c in CONFIGS))
ATTESTATIONS = ("screen", "audible", "webaudio", "video", "mse", "seek", "pause_resume",
                "background", "close_silent", "webgl", "webgl2", "no_corruption")
REVIEW = ("independent", "sandbox", "network", "profiles_xgen", "media_ipc", "gpu",
          "dependencies", "maintenance_warnings", "native_libraries", "licenses")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def machine():
    release = platform.freedesktop_os_release()
    return dict(os=release["ID"], version=release["VERSION_ID"],
                arch=platform.machine(), kernel=platform.release())


def validate_target(target):
    require((target["os"], target["version"], target["arch"]) == ("ubuntu", "26.04", "x86_64"),
            "La qualification exige Ubuntu 26.04 x86-64")


def diagnostics():
    output = subprocess.check_output([binaries()["genez"], "--diagnostics", "--json"],
                                     env={"GENEZ_SANDBOX": "0"}, text=True, timeout=20)
    report = json.loads(output)
    require(report["production"] is True and report["protection"] == "Active"
            and report["navigation"] is True, "Confinement indisponible")
    return report


def inventory(build, directory):
    packages = subprocess.check_output(
        ["dpkg-query", "-W", "-f=${binary:Package}\t${Version}\t${db:Status-Abbrev}\n"],
        text=True)
    native = {}
    for line in packages.splitlines():
        package, version, status = line.split("\t")
        if status.startswith("ii") and re.match(
                r"^(?:lib(?:c6|drm|gl|egl|vulkan|gstreamer|gst|pipewire|pulse|fontconfig|freetype|"
                r"wayland|x11|nvidia|asound|opus|vpx|secret|dbus)|gstreamer1\.0|pipewire|pulseaudio|"
                r"libqt6|python3-pyqt6|geoclue-2\.0|gnome-keyring|dbus(?:-|$|:)|mesa-|ffmpeg|fontconfig|fonts-)", package):
            native[package] = version
    document = sbom()
    for category in ("programs", "sysroot"):
        for name, sha in build[category].items():
            document["components"].append({
                "type": "application" if category == "programs" else "file",
                "name": name, "hashes": [{"alg": "SHA-256", "content": sha}]})
    for name, version in native.items():
        document["components"].append({"type": "library", "name": name, "version": version,
            "properties": [{"name": "genez:scope", "value": "installed-linux-package"}]})
    for pattern in ("**/*.ttf", "**/*.otf", "**/*.woff2"):
        for font in (ROOT / "apps").glob(pattern):
            document["components"].append({"type": "file", "name": str(font.relative_to(ROOT)),
                "hashes": [{"alg": "SHA-256", "content": digest(font)}]})
    save(directory / "sbom.cdx.json", document)
    return dict(components=len(document["components"]), linux_packages=len(native))


def evidence_header(data, build, keys):
    require(data["build"] == build and data["schema"] == 1, "Version ou schéma différent")
    require(isinstance(data["operator"], str) and data["operator"].strip(), "Opérateur absent")
    require(all(data.get(key) is True for key in keys), "Contrôles manuels incomplets")
    require(type(data["major_regressions"]) is int and data["major_regressions"] == 0,
            "Régression majeure ou résultat inconnu")


def number(value, name):
    require(type(value) in (float, int) and math.isfinite(value) and value >= 0,
            f"Mesure invalide pour {name}")
    return value


def hardware(data, build, config, run):
    evidence_header(data, build, ATTESTATIONS)
    require(data["configuration"] == config and data["run"] == run["run"], "Essai différent")
    soft = config == "software"
    if not soft:
        endurance.require_device(config, run["devices"])
        require(data["device"] in run["devices"] and data["gpu_class_confirmed"] is True,
                "Classe ou identifiant du GPU non confirmé")
    require(number(data["av_drift_ms"], "audio/vidéo") <= 80, "Dérive audio/vidéo excessive")
    require(isinstance(data["reference"], str) and data["reference"].strip(),
            "Référence de comparaison absente")
    for mode, minimum in (("1080p", 50 if soft else 58), ("4k", 50 if soft else 55)):
        item = data[mode]
        fps = number(item["fps"], "fps")
        latency = number(item["input_p95_ms"], "latence")
        reference = number(item["reference_fps"], "référence")
        delay = number(item["reference_input_p95_ms"], "référence")
        require(reference > 0 and fps >= max(minimum, reference * .95), f"Cadence insuffisante en {mode}")
        require(0 < latency <= min(80 if soft else 50, delay * 1.05), f"Latence excessive en {mode}")


def review(data, build):
    evidence_header(data, build, REVIEW)
    for key in ("critical", "high"):
        require(type(data[key]) is int and data[key] == 0, "Risque de sécurité non levé")


def template(build, config=None, run=None):
    keys = ATTESTATIONS if config else REVIEW
    obj = {"schema": 1, "build": build, "operator": "", "major_regressions": None,
           **dict.fromkeys(keys)}
    if not config:
        return obj | {"critical": None, "high": None}
    metrics = dict.fromkeys(("fps", "input_p95_ms", "reference_fps", "reference_input_p95_ms"))
    return obj | {"configuration": config, "run": run["run"], "device": None,
                  "gpu_class_confirmed": None, "av_drift_ms": None, "reference": "",
                  "1080p": metrics.copy(), "4k": metrics.copy()}


def load_report(base, name, build):
    record = json.loads((base / f"{name}.json").read_text())
    require(record["schema"] == 1 and record["build"] == build and record["action"] == name
            and record["status"] == "PASS", "Résultat absent ou non validé")
    validate_target(record["target"])
    require(re.fullmatch(r"[a-z0-9._-]+", record["run"]) and record["run"].startswith(name + "-"),
            "Identifiant incorrect")
    path = base / record["run"]
    require(json.loads((path / "report.json").read_text()) == record, "Rapports différents")
    for file, sha in record["files"].items():
        require(Path(file).name == file and digest(path / file) == sha, "Pièce absente ou modifiée")
    if name.startswith("endurance-"):
        require(record["seconds"] == endurance.DAY and record["cycles"] == endurance.DAY // endurance.CYCLE
                and "samples.jsonl" in record["files"], "Endurance incomplète")
        metrics = endurance.replay(path / "samples.jsonl", name.removeprefix("endurance-"))
        require(all(record[key] == value for key, value in metrics.items()),
                "Le résumé ne correspond pas aux mesures")
    if name == "review" or name.startswith("hardware-"):
        require(re.fullmatch(r"[a-f0-9]{64}", record["attachment_sha256"]), "Compte rendu absent")
    if name in ("audit", "regression"):
        validate_checks(name, record["checks"], record["files"])
    return record


def aggregate(base, build):
    failed, results = {}, {}
    for name in REQUIRED:
        try:
            record = load_report(base, name, build)
            if name == "review":
                review(record["evidence"], build)
            elif name.startswith("hardware-"):
                config = name.split("-")[1]
                hardware(record["evidence"], build, config, results["endurance-"+config])
            results[name] = record
        except (OSError, KeyError, TypeError, ValueError, AttributeError, OverflowError) as err:
            failed[name] = "absent" if isinstance(err, FileNotFoundError) else str(err)
    if not failed:
        require(results["endurance-integrated"]["devices"] != results["endurance-dedicated"]["devices"],
                "Les deux configurations utilisent le même GPU")
    return failed


def artifacts(path):
    return {p.name: digest(p) for p in path.iterdir() if p.is_file()}


def execute(args):
    build = identity()
    fingerprint = encode(build)
    action = args.action
    if args.configuration:
        action += "-" + args.configuration
    if args.action == "endurance" and args.minutes != 1440:
        action = "rehearsal-" + args.configuration
    base = OUT / fingerprint
    base.mkdir(parents=True, mode=0o700, exist_ok=True)
    path = Path(tempfile.mkdtemp(prefix=action+"-", dir=base))
    record = dict(schema=1, build=fingerprint, run=path.name, action=action, status="BLOCKED",
                  target=machine(), start=time.time())
    print(path, flush=True)
    # A stopped re-run must never leave the old success as the current result.
    save(base / f"{action}.json", record)
    try:
        record["contract"] = production_contract(binaries())
        validate_target(record["target"])
        if action == "production":
            record["blocked"] = aggregate(base, fingerprint)
            require(not record["blocked"], "Preuves incomplètes")
            record["diagnostics"] = diagnostics()
        elif action == "inventory":
            save(path / "build.json", build)
            save(path / "review.template.json", template(fingerprint))
            record.update(inventory(build, path))
        elif action in ("regression", "targeted", "audit"):
            checks = Checks(path)
            record["checks"] = checks.entries
            if action == "audit":
                record.update(inventory(build, path))
                checks.audit(args.db.resolve())
            elif action == "regression":
                record["diagnostics"] = diagnostics()
                checks.regression(binaries()["genez"])
            else:
                checks.targeted()
            failed = [k for k, v in checks.entries.items() if not v["ok"]]
            require(not failed, "Échecs de contrôle " + ", ".join(failed))
            if action != "targeted":
                validate_checks(action, checks.entries, artifacts(path))
        elif args.action == "endurance":
            record["diagnostics"] = diagnostics()
            record.update(endurance.run(binaries()["genez"], args.configuration, args.minutes*60,
                                        path / "samples.jsonl"))
            save(path / "hardware.template.json", template(fingerprint, args.configuration, record))
        else:
            data = json.loads(args.evidence.read_text())
            if action == "review":
                review(data, fingerprint)
            else:
                previous = load_report(base, "endurance-"+args.configuration, fingerprint)
                hardware(data, fingerprint, args.configuration, previous)
            require(args.report.is_file() and args.report.stat().st_size > 0, "Compte rendu absent")
            require(digest(args.report) != digest(args.evidence), "Compte rendu distinct requis")
            record.update(evidence=data, attachment_sha256=digest(args.report))
        require(identity() == build, "Code ou binaires modifiés durant la vérification")
        record["status"] = "PASS"
    except (OSError, KeyError, TypeError, ValueError, RuntimeError, subprocess.SubprocessError,
            KeyboardInterrupt) as error:
        record["error"] = str(error) or type(error).__name__
        print(record["error"], file=sys.stderr)
    finally:
        record["finish"] = time.time()
        record["files"] = artifacts(path)
        save(path / "report.json", record)
        save(base / f"{action}.json", record)
    print(record["status"], path / "report.json")
    if record.get("blocked"):
        print(json.dumps(record["blocked"], ensure_ascii=False))
    return 0 if record["status"] == "PASS" else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="action", required=True)
    for name in ("inventory", "targeted", "regression", "production"):
        modes.add_parser(name)
    audit = modes.add_parser("audit")
    audit.add_argument("--db", type=Path, default=TOOLS / "advisory-db")
    for name in ("endurance", "hardware", "review"):
        mode = modes.add_parser(name)
        if name != "review":
            mode.add_argument("--configuration", choices=CONFIGS, required=True)
        if name == "endurance":
            mode.add_argument("--minutes", type=int, default=1440,
                              help="Multiple de 5, de 5 à 1440. Seules 24 h comptent.")
        else:
            mode.add_argument("--evidence", type=Path, required=True)
            mode.add_argument("--report", type=Path, required=True)
    parser.set_defaults(configuration=None)
    args = parser.parse_args()
    if args.action == "endurance" and (not 5 <= args.minutes <= 1440 or args.minutes % 5):
        parser.error("Durée attendue en multiples de cinq minutes, entre 5 et 1440.")
    os.umask(0o077)
    return execute(args)


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        raise SystemExit(f"BLOCKED · {error}") from error
