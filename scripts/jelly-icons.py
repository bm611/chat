#!/usr/bin/env python3
"""Turn icons of Jelly (https://madeofjelly.com) into the ones of this app.

Usage: scripts/jelly-icons.py <checkout of github.com/minwookshin/madeofjelly>

Jelly's icons are drawn in color with white details on top. GPUI draws an icon
in one color and only looks at how opaque it is, which would fill the details
in. So whatever is white becomes a hole. Each icon is saved under the name of
the Lucide icon it takes the place of; see src/icons.rs.
"""

import pathlib
import re
import shutil
import sys
import xml.etree.ElementTree as ET

OUT = pathlib.Path(__file__).parent.parent / "assets" / "jelly"
SVG = "http://www.w3.org/2000/svg"

# Lucide's name, Jelly's name, and a transform for those that need one.
ICONS = {
    "arrow-down": ("ArrowRight", "rotate(90)"),
    "arrow-down-to-line": ("Download", ""),
    "arrow-up": ("ArrowRight", "rotate(-90)"),
    "arrow-up-right": ("ArrowRight", "rotate(-45)"),
    "badge-check": ("Verified", ""),
    "boxes": ("Model", ""),
    "brain": ("Brain", ""),
    "check": ("Check", "scale(1.5)"),
    "chevron-down": ("Chevron", ""),
    "chevron-left": ("Chevron", "rotate(90)"),
    "chevron-right": ("Chevron", "rotate(-90)"),
    "chevron-up": ("Chevron", "rotate(180)"),
    "chevrons-up-down": ("ChevronsUpDown", ""),
    "circle-alert": ("CircleAlert", ""),
    "circle-arrow-down": ("Send", "rotate(180)"),
    "circle-check": ("Check", ""),
    "circle-stop": ("Stop", ""),
    "circle-x": ("CircleX", ""),
    "close": ("Close", ""),
    "cloud": ("Cloud", ""),
    "copy": ("Copy", ""),
    "cpu": ("Variable", ""),
    "download": ("Download", ""),
    "ellipsis": ("More", ""),
    "external-link": ("ExternalLink", ""),
    "file-text": ("File", ""),
    "folder": ("Folder", ""),
    "git-fork": ("Fork", ""),
    "globe": ("Globe", ""),
    "hard-drive": ("HardDrive", ""),
    # Up a little: the card in front is most of what shows, and it is low.
    "images": ("Gallery", "translate(0 -1)"),
    "inbox": ("Inbox", ""),
    "info": ("Info", ""),
    "laptop": ("Laptop", ""),
    "layers": ("Context", ""),
    "layout-grid": ("Grid", ""),
    "loader": ("Loader", ""),
    "memory-stick": ("Memory", ""),
    "minus": ("Minus", ""),
    "paintbrush": ("Paintbrush", ""),
    "palette": ("Palette", ""),
    "panel-left": ("Sidebar", ""),
    "paperclip": ("Attach", ""),
    "pencil": ("Edit", ""),
    "plus": ("Plus", ""),
    "rotate-cw": ("Retry", ""),
    "search": ("Search", ""),
    "settings": ("Settings", ""),
    "sliders-horizontal": ("Sliders", ""),
    "square-pen": ("NewChat", ""),
    "trash": ("Trash", ""),
    "triangle-alert": ("Warning", ""),
    "wand-sparkles": ("Wand", ""),
    "x": ("Close", ""),
    "zap": ("Bolt", ""),
}

# Only the white details of these are wanted: the tick without its circle.
DETAILS_ONLY = {"check"}

# The shapes an image can have, which Jelly has no icons for: width and height.
FRAMES = {
    "square": (18, 18),
    "rectangle-horizontal": (21, 15),
    "rectangle-vertical": (15, 21),
}


def is_detail(element: ET.Element) -> bool:
    colors = {element.get(key, "").lower() for key in ("fill", "stroke")}
    return not colors.isdisjoint({"white", "#fff", "#ffffff"})


def drop_hidden(element: ET.Element) -> None:
    """Remove what only shows while Jelly's animations play."""
    for child in list(element):
        if child.get("opacity") == "0":
            element.remove(child)
        else:
            drop_hidden(child)


def convert(source: str, transform: str, details_only: bool) -> str:
    root = ET.fromstring(source)
    art = root.find(f"{{{SVG}}}g")
    drop_hidden(art)
    if details_only:
        for child in list(art):
            if not is_detail(child):
                art.remove(child)
    # In a mask, white is kept and black is cut out.
    for element in art.iter():
        detail = is_detail(element) and not details_only
        for key in ("fill", "stroke"):
            if element.get(key, "none") != "none":
                element.set(key, "black" if detail else "white")
    if transform:
        art.set("transform", transform)
    art = re.sub(r' xmlns(:\w+)?="[^"]*"', "", ET.tostring(art, encoding="unicode"))
    art = re.sub(r"<(/?)ns\d+:", r"<\1", art)
    area = 'x="-12" y="-12" width="24" height="24"'
    return (
        f'<svg xmlns="{SVG}" width="24" height="24" viewBox="-12 -12 24 24">'
        f'<mask id="m" maskUnits="userSpaceOnUse" {area}>{art}</mask>'
        f'<rect {area} mask="url(#m)"/></svg>\n'
    )


def frame(width: float, height: float) -> str:
    line = 3
    return (
        f'<svg xmlns="{SVG}" width="24" height="24" viewBox="-12 -12 24 24">'
        f'<rect x="{(line - width) / 2}" y="{(line - height) / 2}" '
        f'width="{width - line}" height="{height - line}" rx="3.5" '
        f'fill="none" stroke="black" stroke-width="{line}"/></svg>\n'
    )


def main() -> None:
    jelly = pathlib.Path(sys.argv[1])
    OUT.mkdir(exist_ok=True)
    for name, (original, transform) in ICONS.items():
        source = (jelly / "svg" / f"Jelly{original}.svg").read_text(encoding="utf-8")
        icon = convert(source, transform, name in DETAILS_ONLY)
        (OUT / f"{name}.svg").write_text(icon, encoding="utf-8")
    for name, (width, height) in FRAMES.items():
        (OUT / f"{name}.svg").write_text(frame(width, height), encoding="utf-8")
    shutil.copy(jelly / "LICENSE", OUT / "LICENSE")


if __name__ == "__main__":
    main()
