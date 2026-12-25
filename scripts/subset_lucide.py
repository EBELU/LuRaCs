#!/usr/bin/env python3
"""Regenerate `frontends/luracs-egui-kit/assets/lucide-subset.ttf` from the
`IconId::lucide` mappings in `frontends/luracs-egui-kit/src/widgets/icons.rs`.

Requires `fonttools` and a populated Cargo registry cache for `lucide-icons`.
"""

from __future__ import annotations

import glob
import os
import re
import sys
from pathlib import Path

from fontTools.subset import Options, Subsetter
from fontTools.ttLib import TTFont

REPO_ROOT = Path(__file__).resolve().parent.parent
ICONS_RS = REPO_ROOT / "frontends/luracs-egui-kit/src/widgets/icons.rs"
OUTPUT_TTF = REPO_ROOT / "frontends/luracs-egui-kit/assets/lucide-subset.ttf"


def find_lucide_crate() -> Path:
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    candidates = sorted(
        glob.glob(str(cargo_home / "registry/src/*/lucide-icons-*")),
        reverse=True,
    )
    for cand in candidates:
        p = Path(cand)
        if (p / "lucide.ttf").is_file() and (p / "src/icon.rs").is_file():
            return p
    sys.exit("error: could not locate lucide-icons crate in Cargo registry cache")


def parse_used_variants(icons_rs: Path) -> list[str]:
    src = icons_rs.read_text(encoding="utf-8")
    variants = sorted(set(re.findall(r"LucideIcon::([A-Za-z0-9_]+)", src)))
    if not variants:
        sys.exit(f"error: no LucideIcon::* variants found in {icons_rs}")
    return variants


def parse_codepoints(icon_rs: Path) -> dict[str, int]:
    src = icon_rs.read_text(encoding="utf-8")
    mapping: dict[str, int] = {}
    for m in re.finditer(r"Icon::([A-Za-z0-9_]+)\s*=>\s*'\\u\{([0-9a-fA-F]+)\}'", src):
        mapping[m.group(1)] = int(m.group(2), 16)
    return mapping


def main() -> None:
    lucide_dir = find_lucide_crate()
    variants = parse_used_variants(ICONS_RS)
    cp_map = parse_codepoints(lucide_dir / "src/icon.rs")

    missing = [v for v in variants if v not in cp_map]
    if missing:
        sys.exit(f"error: unknown LucideIcon variants: {', '.join(missing)}")

    unicodes = [cp_map[v] for v in variants]
    src_ttf = lucide_dir / "lucide.ttf"
    OUTPUT_TTF.parent.mkdir(parents=True, exist_ok=True)

    font = TTFont(str(src_ttf))
    # Upstream lucide.ttf ships a malformed GSUB ligature table that is unused for
    # direct PUA icon codepoint rendering; drop layout tables before subsetting.
    for tag in ("GSUB", "GPOS", "GDEF"):
        if tag in font:
            del font[tag]

    options = Options()
    options.notdef_outline = True
    options.hinting = False
    options.name_IDs = ["*"]

    subsetter = Subsetter(options=options)
    subsetter.populate(unicodes=unicodes)
    subsetter.subset(font)
    font.save(str(OUTPUT_TTF))

    full_sz = src_ttf.stat().st_size
    sub_sz = OUTPUT_TTF.stat().st_size
    print(
        f"Subsetted {len(variants)} glyphs: "
        f"{full_sz / 1024:.1f} KiB -> {sub_sz / 1024:.1f} KiB "
        f"({OUTPUT_TTF.relative_to(REPO_ROOT)})"
    )


if __name__ == "__main__":
    main()
