"""Pack the supplied monochrome SVG paths as shared egui coverage textures.

Runs offline during asset maintenance. The native window icons are the original
128 px exports. All source files are read-only inputs.
"""
import hashlib
import json
from pathlib import Path
import xml.etree.ElementTree as ET


BRAND = Path(__file__).resolve().parents[1] / "apps/genez-desktop/assets/brand"


def record(path, **metadata):
    data = path.read_bytes()
    return dict(path=path.name, bytes=len(data), sha256=hashlib.sha256(data).hexdigest(), **metadata)


def main():
    import cairo
    import gi

    gi.require_version("Rsvg", "2.0")
    from gi.repository import Rsvg

    sources = [record(BRAND / "favicon.svg", original="Favicons/favicon.svg")]
    outputs = []
    for color, name in (("black", "noir"), ("white", "blanc")):
        sources.append(record(BRAND / f"icon-{color}.png", original=f"Favicons/{name}/genez-128.png"))

    # Both layouts use the two stand-alone drawings. Keep the supplied
    # horizontal signature as the reference without baking a third texture.
    for kind, original, dimensions, width in (
        ("symbol", "Symbole/GENEZ-symbole", (1024, 1024), 384),
        ("wordmark", "Lettrage/GENEZ-texte", (600, 144), 800),
        ("signature", "Signature/GENEZ", (800, 192), None),
    ):
        black = BRAND / f"{kind}-black.svg"
        white = BRAND / f"{kind}-white.svg"
        data = black.read_bytes()
        if data.count(b'fill="#000000"') != 1 or data.replace(b'#000000', b'#FFFFFF') != white.read_bytes():
            raise ValueError(f"{kind}: light and dark paths must be identical")
        sources.append(record(black, original=f"{original}-noir.svg"))
        sources.append(record(white, original=f"{original}-blanc.svg"))
        svg = ET.fromstring(data)
        w, h = dimensions
        view = (0, 0, w, h)
        if (int(svg.attrib["width"]), int(svg.attrib["height"])) != dimensions or (
            tuple(map(int, svg.attrib["viewBox"].split())) != view
        ):
            raise ValueError(f"{kind}: invalid source viewport")
        if width is None:
            continue
        height, remainder = divmod(width * h, w)
        if remainder or not 1 <= height <= 1024:
            raise ValueError(f"{kind}: invalid texture dimensions")
        # A8 encodes coverage alone. Both themes sample the same texture.
        surface = cairo.ImageSurface(cairo.FORMAT_A8, width, height)
        context = cairo.Context(surface)
        context.set_antialias(cairo.ANTIALIAS_BEST)
        viewport = Rsvg.Rectangle()
        viewport.width, viewport.height = width, height
        if not Rsvg.Handle.new_from_data(data).render_document(context, viewport):
            raise RuntimeError(f"Cannot prepare {kind}")
        mask = BRAND / f"{kind}-mask.png"
        surface.write_to_png(str(mask))
        outputs.append(record(mask, width=width, height=height, source=black.name, viewBox=view))

    manifest = dict(collection="GENEZ-Capitales", sources=sources, outputs=outputs,
                    renderer=f"librsvg {Rsvg.MAJOR_VERSION}.{Rsvg.MINOR_VERSION}.{Rsvg.MICRO_VERSION}")
    (BRAND / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")


if __name__ == "__main__":
    main()
