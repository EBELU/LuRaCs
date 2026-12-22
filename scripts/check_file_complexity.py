#!/usr/bin/env python3
"""Check per-file cognitive complexity across LuRaCs using `rust-code-analysis-cli`.

Measures SonarSource Cognitive Complexity on production Rust code (excluding
`tests/`, `tests.rs`, `*_tests.rs`, and inline `#[cfg(test)]` blocks by default)
and exits non-zero when any file exceeds `--max-cog-sum` (default: 150).
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent

DEFAULT_PATHS = [
    "src",
    "crates",
    "frontends/luracs-egui",
    "frontends/luracs-egui-kit",
    "frontends/luracs-egui-screens",
    "frontends/luracs-egui-tabs",
    "frontends/luracs-egui-tools",
    "frontends/luracs-egui-dialogs",
    "frontends/luracs-headless",
    "vendor/ortec",
]

MOBILE_PATHS = [
    "frontends/luracs-mobile/src-tauri/src",
    "frontends/luracs-mobile/plugins/tauri-plugin-luracs-android/src",
]

CFG_TEST_RE = re.compile(r"^\s*#\[cfg\([^]]*\btest\b[^]]*\)\]\s*$")


def _strip_comments_and_strings(line: str) -> str:
    """Return a simplified copy of `line` with string literals and `//` comments removed."""
    out: list[str] = []
    i = 0
    n = len(line)
    in_str = False
    while i < n:
        ch = line[i]
        if in_str:
            if ch == "\\" and i + 1 < n:
                i += 2
                continue
            if ch == '"':
                in_str = False
            i += 1
            continue
        if ch == "/" and i + 1 < n and line[i + 1] == "/":
            break
        if ch == '"':
            in_str = True
            i += 1
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def strip_cfg_test(src: str) -> str:
    """Remove top-level/inline `#[cfg(test)]` items (typically `mod tests { ... }`)."""
    lines = src.splitlines(keepends=True)
    out: list[str] = []
    i = 0
    n = len(lines)
    while i < n:
        if CFG_TEST_RE.match(lines[i]):
            i += 1
            while i < n and (
                lines[i].strip().startswith("#[")
                or lines[i].strip().startswith("//")
                or lines[i].strip() == ""
            ):
                i += 1
            if i >= n:
                break
            code0 = _strip_comments_and_strings(lines[i])
            if ";" in code0 and "{" not in code0:
                i += 1
                continue
            depth = 0
            started = False
            while i < n:
                code = _strip_comments_and_strings(lines[i])
                for ch in code:
                    if ch == "{":
                        depth += 1
                        started = True
                    elif ch == "}":
                        depth -= 1
                i += 1
                if started and depth <= 0:
                    break
            continue
        out.append(lines[i])
        i += 1
    return "".join(out)


def count_functions(node: dict) -> int:
    total = 1 if node.get("kind") == "function" else 0
    for child in node.get("spaces", []):
        total += count_functions(child)
    return total


def is_test_file(path: Path) -> bool:
    parts = set(path.parts)
    if "tests" in parts:
        return True
    return path.name == "tests.rs" or path.name.endswith("_tests.rs")


def collect_metrics(
    paths: list[str], include_tests: bool
) -> list[dict[str, object]]:
    binary = shutil.which("rust-code-analysis-cli")
    if binary is None:
        print(
            "error: `rust-code-analysis-cli` not found on PATH.\n"
            "Install it with: cargo install rust-code-analysis-cli",
            file=sys.stderr,
        )
        raise SystemExit(2)

    with tempfile.TemporaryDirectory() as tmp_src, tempfile.TemporaryDirectory() as tmp_out:
        tmp_src_path = Path(tmp_src)
        file_count = 0
        for rel in paths:
            root = (REPO_ROOT / rel).resolve()
            if not root.exists():
                continue
            candidates = [root] if root.is_file() else sorted(root.rglob("*.rs"))
            for src_file in candidates:
                if "target" in src_file.parts:
                    continue
                if not include_tests and is_test_file(src_file):
                    continue
                rel_file = src_file.relative_to(REPO_ROOT)
                dst = tmp_src_path / rel_file
                dst.parent.mkdir(parents=True, exist_ok=True)
                content = src_file.read_text(encoding="utf-8")
                if not include_tests:
                    content = strip_cfg_test(content)
                dst.write_text(content, encoding="utf-8")
                file_count += 1

        if file_count == 0:
            return []

        res = subprocess.run(
            [binary, "-m", "-O", "json", "-o", tmp_out, "-I", "*.rs", "-p", tmp_src],
            capture_output=True,
            text=True,
            check=False,
        )
        if res.returncode != 0:
            print(res.stderr, file=sys.stderr)
            raise SystemExit(res.returncode)

        prefix = str(tmp_src_path) + "/"
        rows: list[dict[str, object]] = []
        for jf in Path(tmp_out).rglob("*.json"):
            data = json.loads(jf.read_text(encoding="utf-8"))
            name = data.get("name", "")
            if name.startswith(prefix):
                name = name[len(prefix) :]
            metrics = data.get("metrics", {})
            cog = metrics.get("cognitive", {})
            cyc = metrics.get("cyclomatic", {})
            loc = metrics.get("loc", {})
            rows.append(
                {
                    "file": name,
                    "cog_sum": float(cog.get("sum") or 0.0),
                    "cog_max": float(cog.get("max") or 0.0),
                    "cog_avg": float(cog.get("average") or 0.0),
                    "cyc_sum": float(cyc.get("sum") or 0.0),
                    "sloc": float(loc.get("sloc") or 0.0),
                    "fns": count_functions(data),
                }
            )
        rows.sort(key=lambda r: (r["cog_sum"], r["cog_max"]), reverse=True)
        return rows


def print_table(rows: list[dict[str, object]]) -> None:
    print(f"{'CogSum':>7} {'CogMax':>6} {'CogAvg':>6} {'CycSum':>7} {'SLOC':>6} {'Fns':>4}  File")
    print("-" * 100)
    for r in rows:
        print(
            f"{r['cog_sum']:7.0f} {r['cog_max']:6.0f} {r['cog_avg']:6.1f} "
            f"{r['cyc_sum']:7.0f} {r['sloc']:6.0f} {r['fns']:4d}  {r['file']}"
        )


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Check per-file cognitive complexity with rust-code-analysis-cli."
    )
    parser.add_argument(
        "--max-cog-sum",
        type=float,
        default=150.0,
        help="Maximum allowed file cognitive complexity sum (default: 150).",
    )
    parser.add_argument(
        "--warn-cog-max",
        type=float,
        default=25.0,
        help="Advisory threshold for max single-function cognitive complexity (default: 25; 0 to disable).",
    )
    parser.add_argument(
        "--strict-cog-max",
        action="store_true",
        help="Also fail (exit 1) when any file exceeds --warn-cog-max.",
    )
    parser.add_argument(
        "--include-tests",
        action="store_true",
        help="Include test files and inline #[cfg(test)] blocks.",
    )
    parser.add_argument(
        "--include-mobile",
        action="store_true",
        help="Also scan frontends/luracs-mobile Rust crates.",
    )
    parser.add_argument(
        "--top",
        type=int,
        default=0,
        help="Print the top N files regardless of pass/fail.",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit machine-readable JSON summary.",
    )
    parser.add_argument(
        "paths",
        nargs="*",
        help="Optional repo-relative paths to scan (defaults to workspace + vendor/ortec).",
    )
    return parser.parse_args()


def main() -> int:
    args = parse_args()
    paths = list(args.paths) if args.paths else list(DEFAULT_PATHS)
    if args.include_mobile and not args.paths:
        paths.extend(MOBILE_PATHS)

    rows = collect_metrics(paths, include_tests=args.include_tests)
    over_sum = [r for r in rows if float(r["cog_sum"]) > args.max_cog_sum]
    over_max = (
        [r for r in rows if float(r["cog_max"]) > args.warn_cog_max]
        if args.warn_cog_max > 0
        else []
    )

    failed = bool(over_sum) or (args.strict_cog_max and bool(over_max))

    if args.json:
        payload = {
            "files_analyzed": len(rows),
            "max_cog_sum": args.max_cog_sum,
            "warn_cog_max": args.warn_cog_max,
            "violations": over_sum,
            "cog_max_warnings": over_max,
            "top": rows[: args.top] if args.top > 0 else [],
            "passed": not failed,
        }
        print(json.dumps(payload, indent=2))
        return 1 if failed else 0

    mode = "all code" if args.include_tests else "prod-only"
    print(
        f"Analyzed {len(rows)} Rust files ({mode}); "
        f"cap: CogSum <= {args.max_cog_sum:.0f}"
        + (f", advisory: CogMax <= {args.warn_cog_max:.0f}" if args.warn_cog_max > 0 else "")
    )

    if args.top > 0:
        print(f"\nTop {min(args.top, len(rows))} files by CogSum:")
        print_table(rows[: args.top])

    if over_sum:
        print(f"\nFAIL: {len(over_sum)} file(s) exceed CogSum > {args.max_cog_sum:.0f}:")
        print_table(over_sum)
    else:
        print(f"\nPASS: all files have CogSum <= {args.max_cog_sum:.0f}.")

    if over_max:
        label = "FAIL" if args.strict_cog_max else "WARN"
        only_max = [r for r in over_max if r not in over_sum]
        if only_max or args.strict_cog_max:
            print(
                f"\n{label}: {len(over_max)} file(s) have a function with "
                f"CogMax > {args.warn_cog_max:.0f}"
                + (f" ({len(only_max)} not already listed above):" if only_max else ":")
            )
            if only_max:
                print_table(only_max)

    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
