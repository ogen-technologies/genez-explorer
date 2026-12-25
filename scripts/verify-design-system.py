#!/usr/bin/env python3
"""Verify the native design assets without opening the temporary reference kit."""
from pathlib import Path
import hashlib
import json
import re
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
DESKTOP = ROOT / "apps/genez-desktop"
ASSETS = DESKTOP / "assets/design-system"


def verify_brand():
    brand = DESKTOP / "assets/brand"
    artwork = json.loads((brand / "manifest.json").read_text())
    files = artwork["sources"] + artwork["outputs"]
    assert {item["path"] for item in files} == {
        p.name for p in brand.iterdir() if p.suffix in {".svg", ".png"}
    }
    for record in files:
        path = brand / record["path"]
        data = path.read_bytes()
        assert len(data) == record["bytes"], path
        assert hashlib.sha256(data).hexdigest() == record["sha256"], path

    def paths(name):
        root = ET.parse(brand / f"{name}.svg").getroot()
        assert root.findtext("{*}title") == "GENEZ", name
        return [path.attrib for path in root.findall(".//{*}path")]

    # Both arrangements must use the exact same symbol and five capital letters.
    symbol = paths("favicon")
    wordmark = paths("wordmark-black")
    assert len(symbol) == 2 and len(wordmark) == 5
    for color in ("black", "white"):
        assert paths(f"symbol-{color}") == symbol
        assert paths(f"wordmark-{color}") == wordmark
        assert paths(f"signature-{color}") == symbol + wordmark
    assert {item["path"]: item["source"] for item in artwork["outputs"]} == {
        "symbol-mask.png": "symbol-black.svg",
        "wordmark-mask.png": "wordmark-black.svg",
    }


def main():
    records = json.loads((ASSETS / "fonts/manifest.json").read_text())
    for record in records:
        for path_key, hash_key in [("source", "source_sha256"), ("output", "sha256")]:
            path = ROOT / record[path_key]
            assert path.is_file(), f"Missing local font: {path}"
            assert hashlib.sha256(path.read_bytes()).hexdigest() == record[hash_key], path
    for license_path in ["fonts/dm-sans-LICENSE", "fonts/manrope-LICENSE", "icons/LICENSE"]:
        assert (ASSETS / license_path).is_file(), license_path
    for path in (DESKTOP / "src").rglob("*.rs"):
        text = path.read_text()
        assert not re.search(r'(?:\.\./|/|\\\\)uix(?:/|\\\\)', text), path
        for relative in re.findall(r'include_(?:bytes|str)!\("([^"]+)"\)', text):
            included = (path.parent / relative).resolve()
            assert included.is_relative_to(ROOT), included
            assert included.is_file(), included
            assert not included.is_relative_to(ROOT / "uix"), included
    manifest = json.loads((ASSETS / "provenance.json").read_text())
    for record in manifest["retained_assets"]:
        path = ASSETS / record["path"]
        assert hashlib.sha256(path.read_bytes()).hexdigest() == record["sha256"], path
    verify_brand()
    print(f"Native design assets verified: {len(records)} fonts, {len(manifest['retained_assets'])} retained sources; no UIX runtime dependency.")
    print("GENEZ symbols, capital lettering, signatures, coverage masks and native icons verified.")


if __name__ == "__main__":
    main()
