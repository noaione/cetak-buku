//! Draws a book, with `cetak-buku-epub` to read it and `cetak-buku` to draw it:
//!
//! `cargo run --release -p cetak-buku-epub --example render -- <book.epub> <folder for the images>`

#[path = "../../cetak-buku/examples/library/mod.rs"]
mod library;

use std::error::Error;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use cetak_buku::{File, Options, Painter, Paper, size_of};
use cetak_buku_epub::{Book, EpubError, PageLayout};

fn main() -> Result<(), Box<dyn Error>> {
    let mut all = std::env::args_os().skip(1);
    let (Some(book), Some(folder)) = (all.next(), all.next()) else {
        return Err("usage: render <book.epub> <folder for the images>".into());
    };
    let folder = Path::new(&folder);
    std::fs::create_dir_all(folder)?;

    let book = Book::open(book.as_ref())?;
    let (spine, layouts) = (book.package.spine.clone(), book.package.layouts.clone());
    // One painter for all pages, as it has the fonts.
    let mut painter = Painter::new(library::Library);
    painter.language = book.package.language.clone().unwrap_or_default();
    let book = Mutex::new(book);
    let files = |document: &str, link: &str| {
        let mut book = book.lock().unwrap_or_else(PoisonError::into_inner);
        let (path, data) = book.follow(document, link).ok()??;
        Some(File { path, data })
    };
    let text = |path: &str| -> Result<String, EpubError> {
        let mut book = book.lock().unwrap_or_else(PoisonError::into_inner);
        book.text(path)
    };
    let view = (600.0, 900.0);
    let paper = Paper {
        size: (1200, 1800),
        dpi: 300.0,
        margin: 0.08,
    };

    let mut number = 0;
    let mut pages = Vec::new();
    for (path, layout) in spine.iter().zip(layouts) {
        // shortcut: a page that is an image and not a document is an error, `nmanga` copies those.
        let path = path
            .as_ref()
            .map_err(|name| format!("the book has no {name}"))?;
        let text = text(path)?;
        // Only text that goes on as many pages as it needs has no size.
        let flows = match layout {
            Some(PageLayout::Reflowable) => true,
            Some(PageLayout::Fixed | PageLayout::Roll) => false,
            None => size_of(&text).is_none(),
        };
        if flows {
            let all = |_| true;
            painter.pages(path, &text, &files, &paper, all, |_, page| {
                pages.push(page);
                Ok(())
            })?;
        } else {
            let options = Options {
                view: Some(view),
                ..Options::default()
            };
            pages.push(painter.paint(path, &text, &files, options)?);
        }
        for page in pages.drain(..) {
            number += 1;
            library::whole(&page)?.save(folder.join(format!("{number:04}.png")))?;
        }
    }
    println!("{number} pages");
    Ok(())
}
