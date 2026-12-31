//! Reads the package of an EPUB: its files, the order of its pages, and how they are shown.
//!
//! [`Book`] reads a zip. All other modules only work on text and bytes, so they serve an unpacked folder too.
//! Nothing here draws. That is what `cetak-buku` does.
//!
//! # Example
//!
//! ```no_run
//! use cetak_buku_epub::Book;
//!
//! let mut book = Book::open("book.epub".as_ref())?;
//! for page in book.package.spine.clone().into_iter().flatten() {
//!     let text = book.text(&page)?;
//!     println!("{page}: {} letters", text.chars().count());
//! }
//! # Ok::<(), cetak_buku_epub::EpubError>(())
//! ```

#![forbid(unsafe_code)]

mod book;
pub mod fonts;
pub mod package;
pub mod page;
pub mod path;
pub mod text;
pub mod xml;

pub use book::{Book, EpubError};
pub use package::{Item, Package, PageLayout};
