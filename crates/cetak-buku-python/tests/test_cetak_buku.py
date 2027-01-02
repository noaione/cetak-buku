from __future__ import annotations

import zipfile
from pathlib import Path

import pytest

import cetak_buku
from cetak_buku import (
    MAX_SIDE,
    Book,
    CetakBukuError,
    EpubError,
    NotWellFormedError,
    Options,
    PageLayout,
    Painter,
    PaintError,
    Paper,
    SizeError,
    __build_info__,
    __version__,
    size_of,
)

FIXED_PAGE = """<html xmlns="http://www.w3.org/1999/xhtml">
<head>
  <title>1</title>
  <meta name="viewport" content="width=100, height=50"/>
  <style>body { margin: 0; background: #fff; } p { margin: 0; color: #000; font-size: 16px; }</style>
</head>
<body><p>Hello</p></body>
</html>"""

FLOWING_PAGE = """<html xmlns="http://www.w3.org/1999/xhtml">
<head>
  <title>ch1</title>
  <style>p { margin: 0 0 8px 0; font-size: 14px; }</style>
</head>
<body><p>One line of text.</p><p>Another line of text.</p></body>
</html>"""


def _write_sample_epub(path: Path) -> Path:
    container = """<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"""
    opf = """<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:uuid:00000000-0000-0000-0000-000000000001</dc:identifier>
    <dc:language>en</dc:language>
    <meta property="rendition:layout">pre-paginated</meta>
  </metadata>
  <manifest>
    <item id="p1" href="page1.xhtml" media-type="application/xhtml+xml"/>
    <item id="s1" href="style.css" media-type="text/css"/>
  </manifest>
  <spine>
    <itemref idref="p1"/>
  </spine>
</package>"""
    page = """<html xmlns="http://www.w3.org/1999/xhtml">
<head>
  <title>1</title>
  <meta name="viewport" content="width=80, height=40"/>
  <link rel="stylesheet" href="style.css"/>
</head>
<body><p>Hi</p></body>
</html>"""
    css = "body { margin: 0; background: rgb(255, 0, 0); } p { margin: 0; color: #fff; font-size: 14px; }"

    with zipfile.ZipFile(path, "w") as zf:
        zf.writestr("mimetype", "application/epub+zip")
        zf.writestr("META-INF/container.xml", container)
        zf.writestr("OEBPS/content.opf", opf)
        zf.writestr("OEBPS/page1.xhtml", page)
        zf.writestr("OEBPS/style.css", css)
    return path


def test_metadata() -> None:
    assert __version__ == cetak_buku.__version__
    assert __build_info__["cetak_buku"] == __version__
    assert "python" in __build_info__
    assert MAX_SIDE > 0


def test_size_of() -> None:
    assert size_of(FIXED_PAGE) == (100.0, 50.0)
    assert size_of(FLOWING_PAGE) is None


def test_paint_fixed_page(tmp_path: Path) -> None:
    painter = Painter(language="en", fix_black=False)
    options = Options(scale=1.0)
    assert painter.size("p.xhtml", FIXED_PAGE, options=options) == (100, 50)
    assert painter.only_image("p.xhtml", FIXED_PAGE, options=options) is None

    page = painter.paint("p.xhtml", FIXED_PAGE, options=options)
    assert page.size == (100, 50)
    assert (page.width, page.height) == (100, 50)
    assert page.view == (100.0, 50.0)
    assert page.channels in (1, 3, 4)
    assert len(page.to_bytes()) == page.width * page.height * page.channels
    assert any(word.text == "Hello" for word in page.words)

    out = tmp_path / "page.png"
    page.save(out)
    assert out.exists()
    assert out.stat().st_size > 0
    assert isinstance(painter.taken(), list)


def test_flowing_pages() -> None:
    painter = Painter()
    paper = Paper((200, 300), dpi=96.0, margin=0.05)
    count = painter.count("ch1.xhtml", FLOWING_PAGE, paper)
    assert count >= 1
    pages = painter.pages("ch1.xhtml", FLOWING_PAGE, paper, pages=[0])
    assert len(pages) == 1
    assert pages[0].size == (200, 300)


def test_book_and_render(tmp_path: Path) -> None:
    epub = _write_sample_epub(tmp_path / "sample.epub")
    book = Book.open(epub)
    assert book.package_path == "OEBPS/content.opf"
    assert book.language == "en"
    assert book.identifier == "urn:uuid:00000000-0000-0000-0000-000000000001"
    assert book.spine == ["OEBPS/page1.xhtml"]
    assert book.missing_spine == []
    assert book.layouts == [PageLayout.FIXED]
    assert book.has("OEBPS/style.css")
    assert "OEBPS/style.css" in book.names()
    assert not book.is_protected("OEBPS/style.css")
    assert book.stamp("OEBPS/style.css") is not None
    assert book.read("missing.css") is None

    followed = book.follow("OEBPS/page1.xhtml", "style.css")
    assert followed is not None
    assert followed[0] == "OEBPS/style.css"

    painter = Painter(language=book.language or "")
    text = book.text("OEBPS/page1.xhtml")
    page = painter.paint("OEBPS/page1.xhtml", text, book, Options(scale=1.0))
    assert page.size == (80, 40)
    assert page.channels == 3
    # Top-left pixel comes from the linked stylesheet's red background.
    assert page.to_bytes()[:3] == bytes((255, 0, 0))


def test_files_callback_and_exception_propagation() -> None:
    html = """<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>1</title><meta name="viewport" content="width=20, height=20"/><link rel="stylesheet" href="a.css"/></head>
<body></body></html>"""
    painter = Painter()
    page = painter.paint(
        "p.xhtml",
        html,
        lambda _base, link: (link, b"body { margin: 0; background: rgb(0, 128, 0); }") if link == "a.css" else None,
        Options(scale=1.0),
    )
    assert page.to_bytes()[:3] == bytes((0, 128, 0))

    def boom(_base: str, _link: str) -> bytes:
        raise RuntimeError("callback boom")

    with pytest.raises(RuntimeError, match="callback boom"):
        painter.paint("p.xhtml", html, boom, Options(scale=1.0))


def test_errors(tmp_path: Path) -> None:
    painter = Painter()
    options = Options(scale=1.0)
    with pytest.raises(NotWellFormedError):
        painter.paint("bad.xhtml", "<html><body><p>unclosed</body></html>", options=options)

    with pytest.raises(SizeError):
        painter.paint("nosize.xhtml", FLOWING_PAGE, options=options)

    with pytest.raises(ValueError, match="either scale or width"):
        Options(scale=1.0, width=100)

    with pytest.raises(EpubError):
        Book.open(tmp_path / "does-not-exist.epub")

    assert issubclass(NotWellFormedError, PaintError)
    assert issubclass(PaintError, CetakBukuError)
    assert issubclass(EpubError, CetakBukuError)
