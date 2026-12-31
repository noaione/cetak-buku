# agents

## project

`cetak-buku` turns the documents of an EPUB into pixels in pure Rust, without a browser. it draws manga with a fixed
size, rolls, and novels whose text flows.

- `crates/cetak-buku`: the drawing. it has no image library and opens no files: it asks the caller for both.
- `crates/cetak-buku-epub`: reading the zip, the package, the order of the pages and scrambled fonts.

it started in `nmanga`, which uses it. what ties a book to a command stays there, such as saving and copying
pages that are only an image.

`docs/implementation.md` is how it draws, what it knows of EPUB 3.4 and what is left. `docs/comparing.md` is how to find
out whether a page is right.

## rules

- **commit as you go, never push.** one topic per commit.
- **no conventional commits.** the subject is `stuff: changed thing` or `stuff/specific: changed thing`, lowercase
  words. no body unless the change needs an explanation.
- **no co-author.** no session links or other trailers either.
- **format with the project tools.** `cargo fmt --all` and `cargo clippy --workspace --all-targets -- -D warnings`. fix
  what clippy finds instead of allowing it.
- **keep the crates apart.** neither depends on the other. only the example `render` has both.
- **no image library in `cetak-buku`.** `image` is for its tests and examples. callers bring their own behind
  `Images` and `Picture`.
- **no `unsafe`.** both crates forbid it.
- **licences.** this project is MPL-2.0. no GPL code, also not as a dependency.

## source layout

`crates/cetak-buku/src`, in the order a page goes through it:

- `doc.rs`: the document as a tree. `css.rs`: reading style sheets. `vars.rs` and `calc.rs`: `var()` and `calc()`.
- `style.rs`: what each element gets. `flowing.css` and `defaults.css` are what it has without rules of its own.
- `font.rs`: finding fonts and placing glyphs. `families.rs`: which fonts have the characters of a language.
- `boxes.rs` and `layout.rs`: a place for each box and line. `layout/` has columns, flex and grid, sticky and tables.
- `pages.rs`: cutting text that flows into pages.
- `paint.rs` and `svg.rs`: drawing. `pixels.rs`: what the caller's image library has to do.

`crates/cetak-buku-epub/src` has one module for each kind of thing. `xml.rs` says where each tag is, so that a caller
can change a document without writing all of it again.

## testing

```console
cargo test --workspace
```

- `crates/cetak-buku/tests/pages.rs` has small pages, each for one thing. add one for every bug you fix.
- the tests need fonts of the system, also one for Japanese. on Linux, install `fonts-noto-cjk`.
- after a change to how pages look, compare them with Chrome and with the build before it: `docs/comparing.md`.
- books are not in git. they go into `sandbox/`.

## docs and releasing

- `README.md` is for users. verify its code by running it.
- update `CHANGELOG.md` for anything a user can see. internal refactors do not need an entry.
- a tag `vX.Y.Z` must match the workspace version and have a `## [X.Y.Z]` changelog section.

## pitfalls

- what cannot be drawn is an error that says what and where, never a page that looks nearly right. nobody finds that
  one among 200.
- what CSS says is not valid is skipped, as a browser does. where Chrome does not know a value, follow the
  specification.
- MathML and scripts are never going to be there.
- a `Painter` has the fonts of a book. use one for all of its pages, and not for two books.
- books are not trusted: no input may panic, hang or need more memory than the largest page.
- `vello_cpu`, `harfrust` and `usvg` go with the versions of `hayro` in `nmanga`, which would build two otherwise.
- `image` clamps floats to 0 to 1 when it resizes.
- Chrome on a Mac makes letters bolder than their font says. `scripts/compare.py` turns that off.
- the user edits files while you work. re-read before editing and never revert their changes.
- writing style: lowercase headings, direct sentences, comments explain why.
