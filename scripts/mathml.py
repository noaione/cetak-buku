# /// script
# requires-python = ">=3.10"
# dependencies = ["pillow"]
# ///
"""MathML conformance and browser-comparison harness.

    uv run scripts/mathml.py corpus
    uv run scripts/mathml.py compare [NAME...] [--chrome PATH] [--set golden|samples|all]

`corpus` runs formulary's WPT MathML corpus test (sandbox/wpt/mathml, fetched by
crates/formulary/tools/fetch-wpt.sh). `compare` renders formulary's golden cases
and the samples in scripts/mathml.json next to Chromium's native MathML, using
STIX Two Math at 32px, into target/mathml/.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "target/mathml"
FORMULARY = ROOT / "crates/formulary"
FONT = FORMULARY / "fonts/STIXTwoMath-Regular.otf"
SVG_BIN = ROOT / "target/debug/examples" / ("to_svg.exe" if os.name == "nt" else "to_svg")

PAGE = """<!doctype html>
<meta charset="utf-8">
<style>
  @font-face {{
    font-family: "STIX Two Math";
    src: url("{font}");
  }}
  body {{ margin: 8px; background: white; font-family: sans-serif; }}
  .label {{ font-size: 11px; color: #888; margin: 4px 0 2px; }}
  math {{ font-family: "STIX Two Math"; font-size: 32px; }}
  .box {{ border-left: 3px solid #ddd; padding-left: 10px; min-height: 40px; }}
</style>
<div class="label">formulary</div>
<div class="box"><img src="{svg}"></div>
<div class="label">chromium</div>
<div class="box">{markup}</div>
"""


def find_chrome(given):
    if given:
        return Path(given)
    matches = sorted(ROOT.glob("sandbox/chrome-headless-shell*/chrome-headless-shell*"))
    matches = [path for path in matches if path.is_file()]
    if not matches:
        sys.exit("Chrome Headless Shell not found in sandbox/; pass --chrome PATH")
    return matches[0]


def golden_cases():
    src = (FORMULARY / "tests/golden.rs").read_text(encoding="utf-8")
    pattern = re.compile(
        r'check_golden\(\s*"(\w+)"\s*,\s*(?:r#"(.*?)"#|"(.*?)")\s*,?\s*\)',
        re.DOTALL,
    )
    for match in pattern.finditer(src):
        yield match.group(1), match.group(2) or match.group(3)


def sample_cases():
    cases = json.loads((ROOT / "scripts/mathml.json").read_text(encoding="utf-8"))
    pattern = re.compile(r"<math\b[^>]*>.*?</math>", re.DOTALL | re.IGNORECASE)
    for case in cases:
        match = pattern.search(case["body"])
        if match:
            yield case["name"], match.group(0)


def build():
    command = ["cargo", "build", "-p", "formulary", "--example", "to_svg"]
    subprocess.run(command, cwd=ROOT, check=True)


def render_svg(markup, size):
    done = subprocess.run(
        [str(SVG_BIN), "--size", str(size), "--font", str(FONT)],
        input=markup,
        text=True,
        capture_output=True,
        cwd=ROOT,
        timeout=30,
    )
    if done.returncode != 0:
        raise RuntimeError(done.stderr.strip() or f"to_svg exit code {done.returncode}")
    return done.stdout


def view_box(svg):
    match = re.search(r'viewBox="0 0 ([0-9.]+) ([0-9.]+)"', svg)
    if not match:
        return 300.0, 80.0
    return float(match.group(1)), float(match.group(2))


def screenshot(chrome, page, png, width, height):
    with tempfile.TemporaryDirectory() as profile:
        command = [
            str(chrome),
            "--headless",
            "--disable-gpu",
            "--no-first-run",
            "--allow-file-access-from-files",
            "--hide-scrollbars",
            "--force-device-scale-factor=2",
            f"--window-size={width},{height}",
            f"--user-data-dir={profile}",
            "--virtual-time-budget=1000",
            f"--screenshot={png}",
            page.as_uri(),
        ]
        done = subprocess.run(command, capture_output=True, text=True, timeout=60)
        if not png.exists():
            raise RuntimeError((done.stderr or done.stdout).strip() or "Chrome wrote no screenshot")


def sheet(names, folder):
    paths = [folder / f"{name}.png" for name in names if (folder / f"{name}.png").exists()]
    if not paths:
        return
    width, gap = 600, 10
    rows = [(path, max(1, round(Image.open(path).height * width / Image.open(path).width))) for path in paths]
    cols = 2
    line_height = max(height for _, height in rows) + 28
    output = Image.new("RGB", (cols * (width + gap) + gap, -(-len(rows) // cols) * (line_height + gap) + gap), "#999")
    draw = ImageDraw.Draw(output)
    for index, (path, height) in enumerate(rows):
        x = gap + (index % cols) * (width + gap)
        y = gap + (index // cols) * (line_height + gap)
        image = Image.open(path).convert("RGB")
        image = image.resize((width, height), Image.Resampling.LANCZOS)
        output.paste(image, (x, y + 22))
        draw.text((x + 4, y + 4), path.stem, fill="black")
    output.save(folder / "sheet.png")


def corpus(args):
    env = {**os.environ}
    if args.wpt:
        env["WPT_MATHML"] = str(Path(args.wpt).resolve())
    done = subprocess.run(
        ["cargo", "test", "-p", "formulary", "--test", "wpt_corpus", "--", "--nocapture"],
        cwd=ROOT,
        env=env,
    )
    sys.exit(done.returncode)


def compare(args):
    cases = []
    if args.set in ("golden", "all"):
        cases.extend(golden_cases())
    if args.set in ("samples", "all"):
        cases.extend(sample_cases())
    if args.names:
        cases = [case for case in cases if case[0].startswith(tuple(args.names))]
    if not cases:
        sys.exit("No MathML case has such a name.")

    chrome = find_chrome(args.chrome)
    build()
    folder = OUT
    shutil.rmtree(folder, ignore_errors=True)
    (folder / "svg").mkdir(parents=True)
    done_names = []
    for name, markup in cases:
        try:
            svg = render_svg(markup, 32.0)
            svg_path = folder / "svg" / f"{name}.svg"
            svg_path.write_text(svg, encoding="utf-8")
            width_css, height_css = view_box(svg)
            width = max(520, int(width_css) + 72)
            height = max(220, int(2 * height_css) + 150)
            page = folder / f"{name}.html"
            page.write_text(
                PAGE.format(font=FONT.as_uri(), svg=svg_path.as_uri(), markup=markup),
                encoding="utf-8",
            )
            png = folder / f"{name}.png"
            screenshot(chrome, page, png, width, height)
            done_names.append(name)
            print(f"{name}: ok")
        except Exception as error:
            print(f"{name}: FAILED ({error})")
    if done_names:
        sheet(done_names, folder)
    print(f"\n{len(done_names)}/{len(cases)} comparisons in {folder}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(required=True)
    one = commands.add_parser("corpus", help="run the WPT MathML corpus invariants")
    one.add_argument("--wpt", help="the mathml folder of a WPT checkout")
    one.set_defaults(run=corpus)
    one = commands.add_parser("compare", help="render formulary and Chromium side by side")
    one.add_argument("names", nargs="*", metavar="NAME", help="only cases whose name starts like this")
    one.add_argument("--chrome", help="the path of a Chrome Headless Shell")
    one.add_argument("--set", choices=["golden", "samples", "all"], default="all")
    one.set_defaults(run=compare)
    args = parser.parse_args()
    args.run(args)


if __name__ == "__main__":
    main()
