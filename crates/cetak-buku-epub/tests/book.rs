//! Reads a whole book from a zip.

use std::io::Write;

use cetak_buku_epub::fonts::{ENCRYPTION, Scramble, unscramble};
use cetak_buku_epub::{Book, EpubError, PageLayout};
use tempfile::NamedTempFile;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

const CONTAINER: &str = "<container><rootfiles><rootfile full-path=\"OEBPS/a.opf\" \
    media-type=\"application/oebps-package+xml\"/></rootfiles></container>";
const PACKAGE: &str = "<package unique-identifier=\"u\"><metadata>\
    <dc:identifier id=\"u\">abc</dc:identifier><dc:language>ja</dc:language>\
    <meta property=\"rendition:layout\">pre-paginated</meta></metadata><manifest>\
    <item id=\"a\" href=\"a%20b.xhtml\" media-type=\"application/xhtml+xml\"/></manifest>\
    <spine><itemref idref=\"a\"/><itemref idref=\"b\"/></spine></package>";

fn zip(files: &[(&str, &[u8])]) -> NamedTempFile {
    let file = NamedTempFile::new().unwrap();
    let mut zip = ZipWriter::new(file.reopen().unwrap());
    for (name, data) in files {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
    file
}

#[test]
fn a_book_gives_its_pages_and_fonts() {
    let font: Vec<u8> = (0..2000).map(|at| (at % 251) as u8).collect();
    let mut scrambled = font.clone();
    unscramble(&mut scrambled, Scramble::Idpf, "abc").unwrap();
    let encrypted = |algorithm: &str, path: &str| {
        format!(
            "<EncryptedData><EncryptionMethod Algorithm=\"{algorithm}\"/><CipherData>\
             <CipherReference URI=\"{path}\"/></CipherData></EncryptedData>"
        )
    };
    let encryption = format!(
        "<encryption>{}{}</encryption>",
        encrypted("http://www.idpf.org/2008/embedding", "OEBPS/f.otf"),
        encrypted("http://www.w3.org/2001/04/xmlenc#aes256-cbc", "OEBPS/p.jpg"),
    );
    let file = zip(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        (ENCRYPTION, encryption.as_bytes()),
        ("OEBPS/a.opf", PACKAGE.as_bytes()),
        ("OEBPS/a b.xhtml", b"<html/>"),
        ("OEBPS/f.otf", &scrambled),
        ("OEBPS/p.jpg", b"?"),
    ]);
    let mut book = Book::open(file.path()).unwrap();
    let package = &book.package;
    assert_eq!(
        package.spine,
        [Ok("OEBPS/a b.xhtml".into()), Err("b".into())]
    );
    assert_eq!(package.layouts, [Some(PageLayout::Fixed); 2]);
    assert_eq!(package.language.as_deref(), Some("ja"));
    assert_eq!(book.text("OEBPS/a b.xhtml").unwrap(), "<html/>");

    let page = "OEBPS/a b.xhtml";
    let found = book.follow(page, "./f.otf#x").unwrap();
    assert_eq!(found, Some(("OEBPS/f.otf".into(), font)));
    // As it is in the zip.
    assert_eq!(book.read("OEBPS/f.otf").unwrap(), Some(scrambled));
    assert!(book.is_protected("OEBPS/p.jpg") && !book.is_protected("OEBPS/f.otf"));
    for link in ["p.jpg", "none.png", "../../a.png", "https://a/b.png"] {
        assert_eq!(book.follow(page, link).unwrap(), None, "{link}");
    }
}

#[test]
fn a_book_without_a_package_says_what_is_missing() {
    let file = zip(&[("META-INF/container.xml", CONTAINER.as_bytes())]);
    let Err(EpubError::NotThere { name, .. }) = Book::open(file.path()) else {
        panic!("it has no package");
    };
    assert_eq!(name, "OEBPS/a.opf");
    let file = zip(&[("a.txt", b"")]);
    assert!(Book::open(file.path()).is_err());
}
