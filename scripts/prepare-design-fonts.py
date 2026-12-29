#!/usr/bin/env python3
"""Offline conversion of the bundled OFL sources to egui-compatible static TTF.

This maintenance tool requires fontTools and Brotli, never the application.
All inputs live in assets/design-system; the temporary UIX folder is not used.
"""
from pathlib import Path
import hashlib
import json

from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

ROOT = Path(__file__).resolve().parents[1]
FONTS = ROOT / "apps/genez-desktop/assets/design-system/fonts"


def main():
    records = []
    for family, weights in [("dm-sans", [400, 600]), ("manrope", [600])]:
        for subset in ["latin", "latin-ext"]:
            source = FONTS / "source" / f"{family}-{subset}-wght-normal.woff2"
            for weight in weights:
                font = instantiateVariableFont(TTFont(source), {"wght": weight}, inplace=False)
                font.flavor = None
                # Preserve source timestamps for deterministic local generation.
                font.recalcTimestamp = False
                target = FONTS / f"{family}-{subset}-{weight}.ttf"
                font.save(target, reorderTables=True)
                records.append({
                    "source": str(source.relative_to(ROOT)),
                    "source_sha256": hashlib.sha256(source.read_bytes()).hexdigest(),
                    "weight": weight,
                    "output": str(target.relative_to(ROOT)),
                    "sha256": hashlib.sha256(target.read_bytes()).hexdigest(),
                    "license": "SIL Open Font License 1.1",
                })
    (FONTS / "manifest.json").write_text(json.dumps(records, indent=2) + "\n")


if __name__ == "__main__":
    main()
