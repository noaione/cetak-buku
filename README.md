# cetak-buku

![rust powered](https://img.shields.io/badge/_-rust_powered-%23F74C00?logo=rust&labelColor=%23000)
[![License](https://img.shields.io/github/license/noaione/cetak-buku)](https://github.com/noaione/cetak-buku/blob/master/LICENSE)
[![CI](https://github.com/noaione/cetak-buku/actions/workflows/ci.yml/badge.svg)](https://github.com/noaione/cetak-buku/actions/workflows/ci.yml)

turns the pages of an EPUB into pixels in pure Rust, without a browser. it draws on the CPU with
[Vello](https://github.com/linebender/vello).

> **serik.at image toolkit**
>
> part of the `serik.at image toolkit`:
> - [gambaran](https://github.com/noaione/gambaran-python) — image decoding, conversion, resizing, colour management, and HDR mapping
> - [goresan](https://github.com/noaione/goresan-python) — manga page analysis, filtering, and optional Vulkan acceleration
> - [pemulih-gambar-rt](https://github.com/noaione/pemulih-gambar-rt) — upscaling and restoration inference with CUDA/HIP/Metal/Vulkan backends
> - [cetak-buku](https://github.com/noaione/cetak-buku) *(this project)* — EPUB pages to images, for manga and novels
> - [lukisan](https://github.com/noaione/lukisan-python) — still-image encoding, optimization, and SSIMULACRA2 scoring
> - [prasasti-gambar](https://github.com/noaione/prasasti-gambar) — (*experimental*) exiftool-like image metadata reader and writer in pure Rust

## what it draws

- **manga:** pages with a fixed size, with text, SVG and HTML inside `foreignObject` on top of the art, and rolls.
- **novels:** text on as many pages as it needs, with tables, floats, columns, flex and grid.
- **Japanese:** vertical text, furigana and emphasis marks. Arabic and Hebrew work too.
- **Forms:** static progress bars, buttons, closed selects, common inputs and text areas.
- **Effects:** CSS masks, reflections, color filters, background blending, SVG clip paths and SVG filters.
- **MathML:** presentation MathML (fractions, roots, scripts, tables, stretchy operators, colors, CSS styling and
  legacy `mfenced`/`ms`), laid out by the vendored `formulary` crate with the same font stack and glyph fallback.
- **fonts:** those of the book, also WOFF, WOFF2 and scrambled ones, and those of the system for the rest.

what it cannot draw is an error that says what and where. scripts never run.
[how it draws](docs/implementation.md) has the whole list.

## crates

| crate | purpose |
| --- | --- |
| `cetak-buku` | draws a document. it opens no files and has no image library, you bring both |
| `cetak-buku-epub` | reads the zip: its files, the order of the pages, how they are shown, and scrambled fonts |

neither needs the other, so you can draw from an unpacked folder, or only read a book.

## installation

it is not on crates.io, and needs Rust 1.101 or newer:

```toml
[dependencies]
cetak-buku = { git = "https://github.com/noaione/cetak-buku" }
cetak-buku-epub = { git = "https://github.com/noaione/cetak-buku" }
```

## quickstart

to try it on a book:

```sh
cargo run --release -p cetak-buku-epub --example render -- book.epub out
```

in your own project, put your image library behind the `Images` and `Picture` traits.
[`examples/library/mod.rs`](crates/cetak-buku/examples/library/mod.rs) does that for `image` in about 90 lines.

```rust
use cetak_buku::{File, Images, Options, Page, PaintError, Painter};

fn first_page(library: impl Images + 'static) -> Result<Page, PaintError> {
    // Keep it for all pages of a book, as it has the fonts.
    let painter = Painter::new(library);
    let text = r#"<html xmlns="http://www.w3.org/1999/xhtml">
        <head><title>1</title><meta name="viewport" content="width=600, height=900"/></head>
        <body><p>Hello!</p></body></html>"#;
    // Gets the path of the document and the link in it. `Book::follow` of `cetak-buku-epub` does this.
    let files = |_document: &str, _link: &str| -> Option<File> { None };
    painter.paint("page.xhtml", text, &files, Options::default())
}
```

- **pages:** a `Page` has the image under the whole page, what is on top of it, and where each word is. `Pixels::flat`
  makes one image of both.
- **novels:** use `Painter::pages` with the size of your `Paper`.
- **whole books:** [`examples/render.rs`](crates/cetak-buku-epub/examples/render.rs) puts both crates together.

## documentation

- [how it draws, and what is left](docs/implementation.md)
- [comparing pages with Chrome](docs/comparing.md)

## license

licensed under the [Mozilla Public License 2.0](https://github.com/noaione/cetak-buku/blob/master/LICENSE). the tests
have the font Inter, which is under the [SIL Open Font License](crates/cetak-buku/tests/Inter-OFL.txt).
