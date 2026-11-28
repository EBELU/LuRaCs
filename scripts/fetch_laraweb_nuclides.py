#!/usr/bin/env python3
"""Fetch evaluated nuclide decay data from LNHB Nucléide-Lara (Laraweb)
and convert it into LuRaCs's `resources/nuclide_data/*.json` format.
"""

from __future__ import annotations

import concurrent.futures
import json
import pathlib
import re
import sys
import urllib.parse
import urllib.request

BASE_URL = "https://www.lnhb.fr/Laraweb/"
CHOIX_URL = BASE_URL + "Choix_Lara.php"
RESULT_URL = BASE_URL + "Result_Lara2.php"
OUT_DIR = pathlib.Path(__file__).resolve().parent.parent / "resources" / "nuclide_data"

# Elements whose US/UK spelling in Laraweb might differ from mendeleev;
# fallback to nuclide symbol prefix handles everything cleanly.
TIMEOUT_S = 60


def fetch_bytes(url: str, data: bytes | None = None) -> bytes:
    req = urllib.request.Request(
        url,
        data=data,
        headers={"User-Agent": "LuRaCs-Nuclide-Fetcher/1.0"},
    )
    with urllib.request.urlopen(req, timeout=TIMEOUT_S) as resp:
        return resp.read()


def get_nuclide_list() -> list[str]:
    html = fetch_bytes(CHOIX_URL).decode("latin-1", errors="replace")
    select_match = re.search(
        r'<SELECT name="Nuclide\[\]"[^>]*>(.*?)</SELECT>',
        html,
        re.IGNORECASE | re.DOTALL,
    )
    if not select_match:
        raise RuntimeError("Could not find Nuclide[] <SELECT> in Choix_Lara.php")
    raw = re.findall(r"<OPTION\s*>([^<]+)</OPTION>", select_match.group(1), re.IGNORECASE)
    # Skip "EQUI" pseudo-entries (secular equilibrium mixtures already covered by individual daughters)
    return [n.strip() for n in raw if n.strip() and "EQUI" not in n]


def post_batch_for_lara_links(nuclides: list[str]) -> list[str]:
    params: list[tuple[str, str]] = [("Nuclide[]", n) for n in nuclides]
    params.extend(
        [
            ("Data_show", "1"),
            ("Emi_show", "1"),
            ("X_emission", "1"),
            ("G_emission", "1"),
            ("A_emission", "1"),
            ("Langue", "ENG"),
            ("Form_Origine", "1"),
            ("Show_data", "Show all data"),
        ]
    )
    encoded = urllib.parse.urlencode(params).encode("ascii")
    html = fetch_bytes(RESULT_URL, data=encoded).decode("utf-8", errors="replace")
    links = re.findall(r'Results/[^"\'\s<>]+\.lara\.txt', html)
    # Deduplicate preserving order
    return list(dict.fromkeys(links))


def parse_float(s: str, default: float = -1.0) -> float:
    s = s.strip().replace(",", ".")
    if not s or s in {"?", "-", "—"}:
        return default
    # Handle things like "< 0.1" or "~ 1.2"
    s = re.sub(r"^[<>~=≈\s]+", "", s)
    try:
        return float(s)
    except ValueError:
        return default


def parse_lara_txt(text: str) -> dict | None:
    fields: dict[str, list[list[str]]] = {}
    emissions: list[dict] = []
    in_emissions = False

    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line:
            continue
        if line.startswith("===="):
            in_emissions = False
            continue
        if line.startswith("Energy (keV)"):
            in_emissions = True
            continue
        if line.startswith("----"):
            continue

        if in_emissions:
            parts = [p.strip() for p in line.split(";")]
            if len(parts) < 6:
                continue
            energy = parse_float(parts[0], -1.0)
            if energy < 0.0:
                continue
            energy_err = parse_float(parts[1], -1.0)
            intensity = parse_float(parts[2], -1.0)
            if intensity < 0.0:
                continue
            intensity_err = parse_float(parts[3], -1.0)
            raw_type = parts[4]
            origin = parts[5]
            if raw_type.lower().startswith("x"):
                em_type = "x-ray"
            elif raw_type.lower().startswith("g"):
                em_type = "g"
            elif raw_type.lower().startswith("a"):
                em_type = "alpha"
            else:
                em_type = raw_type
            emissions.append(
                {
                    "Energy (keV)": energy,
                    "Energy error (keV)": energy_err,
                    "I (%)": intensity,
                    "I error (%)": intensity_err,
                    "Type": em_type,
                    "Origin": origin,
                }
            )
        elif ";" in line:
            parts = [p.strip() for p in line.split(";")]
            key = parts[0]
            fields.setdefault(key, []).append(parts[1:])

    nuclide_rows = fields.get("Nuclide", [])
    if not nuclide_rows or not nuclide_rows[0]:
        return None
    nuclide = nuclide_rows[0][0].strip()

    # Element: fallback to symbol from Nuclide (e.g. "Cs-137" -> "Cs")
    elem_rows = fields.get("Element", [])
    element = elem_rows[0][0].strip() if elem_rows and elem_rows[0] else nuclide.split("-")[0]

    z_rows = fields.get("Z", [])
    z_str = z_rows[0][0].strip() if z_rows and z_rows[0] else ""

    ref_rows = fields.get("Reference", [])
    citation_ref = ref_rows[0][0].strip() if ref_rows and ref_rows[0] else "LNHB"

    hl_rows = fields.get("Half-life (s)", [])
    hl_val = parse_float(hl_rows[0][0], 0.0) if hl_rows and len(hl_rows[0]) >= 1 else 0.0
    hl_err = parse_float(hl_rows[0][1], 0.0) if hl_rows and len(hl_rows[0]) >= 2 else 0.0
    if hl_err < 0.0:
        hl_err = 0.0

    sa_rows = fields.get("Specific activity (Bq/g)", [])
    sa_val = parse_float(sa_rows[0][0], 0.0) if sa_rows and len(sa_rows[0]) >= 1 else 0.0
    sa_err = parse_float(sa_rows[0][1], 0.0) if sa_rows and len(sa_rows[0]) >= 2 else 0.0
    if sa_err < 0.0:
        sa_err = 0.0

    daughters: list[list] = []
    for row in fields.get("Daughter(s)", []):
        # Format: (mode) ; Name ; branching ; [unc] ; ...
        idx = 0
        while idx + 2 < len(row):
            if not row[idx].startswith("("):
                idx += 1
                continue
            mode = row[idx].strip()
            d_name = row[idx + 1].strip()
            br = parse_float(row[idx + 2], 0.0)
            if mode and d_name and not d_name.lower().startswith("stable"):
                daughters.append([mode, d_name, max(br, 0.0)])
            idx += 3

    parents: list[list] = []
    for row in fields.get("Possible parent(s)", []):
        idx = 0
        while idx + 2 < len(row):
            if not row[idx].startswith("("):
                idx += 1
                continue
            p_name = row[idx + 1].strip()
            br = parse_float(row[idx + 2], 0.0)
            if p_name:
                parents.append([p_name, max(br, 0.0)])
            idx += 3

    return {
        "citation_ref": citation_ref,
        "Nuclide": nuclide,
        "Element": element,
        "Z": z_str,
        "Daughters": daughters,
        "Parents": parents,
        "Half-life (s)": [hl_val, hl_err],
        "Specific activity (Bq/g)": [sa_val, sa_err],
        "Emissions": emissions,
    }


def main() -> int:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    nuclides = get_nuclide_list()
    print(f"Found {len(nuclides)} nuclides in Choix_Lara.php", flush=True)

    batch_size = 40
    all_links: list[str] = []
    batches = [nuclides[i : i + batch_size] for i in range(0, len(nuclides), batch_size)]
    for b_idx, batch in enumerate(batches, 1):
        links = post_batch_for_lara_links(batch)
        print(f"Batch {b_idx}/{len(batches)}: got {len(links)} .lara.txt links", flush=True)
        all_links.extend(links)

    all_links = list(dict.fromkeys(all_links))
    print(f"Downloading {len(all_links)} .lara.txt files...", flush=True)

    def fetch_and_parse(rel_link: str) -> tuple[str, dict | None]:
        url = BASE_URL + rel_link
        txt = fetch_bytes(url).decode("utf-8", errors="replace")
        return rel_link, parse_lara_txt(txt)

    written = 0
    skipped = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
        for rel_link, record in pool.map(fetch_and_parse, all_links):
            if record is None:
                skipped += 1
                continue
            name = record["Nuclide"]
            out_path = OUT_DIR / f"{name}.json"
            out_path.write_text(json.dumps(record, indent=4) + "\n", encoding="utf-8")
            written += 1

    print(f"Done: wrote {written} JSON files to {OUT_DIR} (skipped {skipped})", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
