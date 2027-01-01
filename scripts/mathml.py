# /// script
# requires-python = ">=3.10"
# dependencies = ["pillow", "html5lib"]
# ///
"""MathML conformance and browser-comparison harness.

    uv run scripts/mathml.py corpus
    uv run scripts/mathml.py compare [NAME...] [--chrome PATH] [--set golden|samples|all]
    uv run scripts/mathml.py reftest [NAME...] [--wpt PATH]

`corpus` runs formulary's WPT MathML corpus test (sandbox/wpt/mathml, fetched by
crates/formulary/tools/fetch-wpt.sh). `compare` renders formulary's golden cases
and the samples in scripts/mathml.json next to Chromium's native MathML, using
STIX Two Math at 32px, into target/mathml/. `reftest` renders WPT's MathML
reftest pages and their reference pages with cetak-buku and compares them
pixel-for-pixel, honouring rel=match and rel=mismatch.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw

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


def normalize_wpt_html(source, page_dir, root):
    """Parse an HTML test page as HTML5 and write it as well-formed XML for draw."""
    import html5lib
    from xml.etree import ElementTree

    parser = html5lib.HTMLParser(tree=html5lib.getTreeBuilder("etree"))
    document = parser.parse(source)
    prefix = os.path.relpath(root, page_dir).replace(os.sep, "/")
    prefix = "" if prefix == "." else prefix + "/"

    def urls(text):
        return re.sub(
            r"(?<![\w:])/(?=(?:fonts|mathml|common|resources|css)/)",
            prefix,
            text,
        )

    def local(tag):
        return tag.rsplit("}", 1)[-1] if isinstance(tag, str) else ""

    # Scripts do not run and would only complicate well-formed output.
    for parent in list(document.iter()):
        for child in list(parent):
            if local(child.tag) in ("script", "noscript"):
                parent.remove(child)
            elif local(child.tag) == "style" and child.text:
                child.text = urls(child.text)

    head = next((e for e in document if local(e.tag) == "head"), None)
    if head is not None:
        meta = ElementTree.Element("{http://www.w3.org/1999/xhtml}meta")
        meta.set("name", "viewport")
        meta.set("content", "width=800, height=600")
        head.insert(0, meta)
        style = ElementTree.Element("{http://www.w3.org/1999/xhtml}style")
        # A fixed body margin is not part of this renderer; keep the page at 0.
        style.text = ""
        head.insert(1, style)

    def esc_text(text):
        # `>` may stay literal in XML text, and CSS selectors need it so.
        return (text or "").replace("&", "&amp;").replace("<", "&lt;")

    def esc_attr(text):
        return esc_text(text).replace('"', "&quot;")

    def write(element, out):
        tag = local(element.tag)
        if not tag:
            return
        attrs = []
        for key, value in element.attrib.items():
            name = key.rsplit("}", 1)[-1]
            if name.startswith("xmlns"):
                continue
            attrs.append(f' {name}="{esc_attr(urls(value))}"')
        out.append(f"<{tag}{''.join(attrs)}>")
        if element.text:
            out.append(esc_text(element.text))
        for child in element:
            write(child, out)
            if child.tail:
                out.append(esc_text(child.tail))
        out.append(f"</{tag}>")

    out = ['<?xml version="1.0" encoding="UTF-8"?>']
    write(document, out)
    return "".join(out)


def reftest(args):
    wpt = Path(args.wpt).resolve() if args.wpt else ROOT / "sandbox/wpt"
    mathml = wpt / "mathml"
    if not mathml.is_dir() or not (wpt / "fonts/ahem.css").is_file():
        sys.exit(f"WPT checkout at {wpt} is incomplete; checkout mathml and fonts")
    cases = []
    for page in sorted(mathml.rglob("*.html")):
        if args.names and not page.relative_to(mathml).as_posix().startswith(tuple(args.names)):
            continue
        text = page.read_text(encoding="utf-8", errors="replace")
        for match in re.finditer(r"<link\b[^>]*>", text, re.I):
            tag = match.group(0)
            rel = re.search(r'rel=["\']?([^"\' >]+)', tag, re.I)
            href = re.search(r'href=["\']([^"\']+)', tag, re.I)
            if not rel or rel.group(1).lower() not in ("match", "mismatch") or not href:
                continue
            ref = (page.parent / href.group(1).split("#")[0]).resolve()
            if ref.is_file():
                cases.append((page.relative_to(mathml), page, ref, rel.group(1).lower()))
                break
    if not cases:
        sys.exit("No WPT MathML reftest matched.")

    subprocess.run(
        ["cargo", "build", "--release", "-p", "cetak-buku", "--example", "draw", "-j", "4"],
        cwd=ROOT,
        check=True,
    )
    draw_bin = ROOT / "target/release/examples/draw"
    folder = OUT / "reftest"
    work = folder / "work"
    shutil.rmtree(work, ignore_errors=True)
    work.mkdir(parents=True)
    shutil.copytree(wpt / "fonts", work / "fonts")
    shutil.copytree(mathml, work / "mathml")
    for css in work.rglob("*.css"):
        prefix = os.path.relpath(work, css.parent).replace(os.sep, "/")
        prefix = "" if prefix == "." else prefix + "/"
        text = css.read_text(encoding="utf-8", errors="replace")
        text = re.sub(
            r"(?<![\w:])/(?=(?:fonts|mathml|common|resources|css)/)",
            prefix,
            text,
        )
        css.write_text(text, encoding="utf-8")

    pages = {}
    skipped = []
    for rel, page, ref, kind in cases:
        name = rel.as_posix()[:-5]
        test_text = page.read_text(encoding="utf-8-sig", errors="replace")
        ref_text = ref.read_text(encoding="utf-8-sig", errors="replace")
        if "<script" in test_text.lower() or "<script" in ref_text.lower():
            skipped.append((name, kind, "dynamic script"))
            continue
        for side, src, text in (("test", page, test_text), ("ref", ref, ref_text)):
            try:
                relpath = src.relative_to(mathml)
            except ValueError:
                relpath = Path("_refs") / f"{abs(hash(str(src)))}-{src.name}"
            target = work / "mathml" / relpath
            target.parent.mkdir(parents=True, exist_ok=True)
            if target.exists():
                target.unlink()
            target.write_text(
                normalize_wpt_html(text, target.parent, work),
                encoding="utf-8",
            )
            pages[(name, side)] = target

    def render(item):
        key, page = item
        out = folder / "render" / key[0] / key[1]
        shutil.rmtree(out, ignore_errors=True)
        out.mkdir(parents=True)
        done = subprocess.run(
            [str(draw_bin), "--scale", "1", str(out), str(page)],
            capture_output=True,
            text=True,
            timeout=60,
        )
        png = out / (page.stem + ".png")
        error = done.stderr.strip().split("\n")[0] if done.returncode else ""
        return key, png if png.exists() else None, error or (None if png.exists() else "no image")

    with ThreadPoolExecutor(4) as pool:
        rendered = {key: (png, error) for key, png, error in pool.map(render, pages.items())}

    def diff_pixels(a, b):
        if a.size != b.size:
            return None
        diff = ImageChops.difference(a.convert("RGB"), b.convert("RGB"))
        r, g, bch = diff.split()
        band = ImageChops.lighter(ImageChops.lighter(r, g), bch)
        hist = band.histogram()
        return sum(hist[1:])

    results = []
    outputs = {}
    for rel, _, _, kind in cases:
        name = rel.as_posix()[:-5]
        if (name, "test") not in pages:
            continue
        test, test_err = rendered[(name, "test")]
        ref, ref_err = rendered[(name, "ref")]
        outputs[name] = (test, ref, kind)
        if not test or not ref:
            results.append((name, kind, "ERROR", test_err or ref_err or "missing image"))
            continue
        a = Image.open(test)
        b = Image.open(ref)
        diff = diff_pixels(a, b)
        if diff is None:
            results.append(
                (name, kind, "FAIL", f"size {a.size[0]}x{a.size[1]} vs {b.size[0]}x{b.size[1]}")
            )
            continue
        ok = diff == 0 if kind == "match" else diff > 0
        results.append((name, kind, "PASS" if ok else "FAIL", f"{diff} px differ"))

    lines = ["test\tkind\tresult\tdetail"]
    for name, kind, result, detail in results:
        lines.append(f"{name}\t{kind}\t{result}\t{detail}")
    for name, kind, why in skipped:
        lines.append(f"{name}\t{kind}\tSKIP\t{why}")
    passed = sum(1 for _, _, result, _ in results if result == "PASS")
    failed = len(results) - passed
    lines.append(
        f"{len(cases)} reftests: {passed} pass, {failed} fail, {len(skipped)} skip (dynamic script)"
    )
    print("\n".join(line for line in lines if "\t" not in line or "FAIL" in line or "ERROR" in line))
    (folder / "result.txt").write_text("\n".join(lines) + "\n", encoding="utf-8")
    fail_dir = folder / "fail"
    shutil.rmtree(fail_dir, ignore_errors=True)
    for name, kind, result, detail in results:
        if result == "PASS":
            continue
        test, ref, _ = outputs[name]
        if not test or not ref:
            continue
        target = fail_dir / name
        target.parent.mkdir(parents=True, exist_ok=True)
        a = Image.open(test).convert("RGB")
        b = Image.open(ref).convert("RGB")
        size = (min(800, max(a.width, b.width)), min(300, max(a.height, b.height)))
        sheet = Image.new("RGB", (size[0] * 2 + 10, size[1]), "#999")
        sheet.paste(a.resize(size), (0, 0))
        sheet.paste(b.resize(size), (size[0] + 10, 0))
        sheet.save(target.with_suffix(".png"))
    print(f"Result: {folder}/result.txt; failure images: {fail_dir}/")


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
    one = commands.add_parser("reftest", help="render WPT MathML reftests against their references")
    one.add_argument("names", nargs="*", metavar="NAME", help="only tests whose path starts like this")
    one.add_argument("--wpt", help="the root of a WPT checkout (default sandbox/wpt)")
    one.set_defaults(run=reftest)
    args = parser.parse_args()
    args.run(args)


if __name__ == "__main__":
    main()
