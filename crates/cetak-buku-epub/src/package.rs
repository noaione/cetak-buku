//! The package document: the files of a book, the order of its pages, and how they are shown.
//!
//! This only works on text, so that it serves a zip and an unpacked folder.

use std::collections::HashMap;

use crate::path::resolve;
use crate::xml::{Node, get, scan, unescape};

/// The file that says where the package document is.
pub const CONTAINER: &str = "META-INF/container.xml";

/// The package document that `container.xml` names.
pub fn rootfile(container: &str) -> Result<String, String> {
    let mut found: Option<(bool, String)> = None;
    scan(container, |_, node| {
        if let Node::Element {
            name: "rootfile",
            attributes,
            ..
        } = node
            && let Some(path) = get(attributes, "full-path")
        {
            let package = get(attributes, "media-type")
                .is_some_and(|kind| kind == "application/oebps-package+xml");
            if found.as_ref().is_none_or(|(before, _)| package && !before) {
                found = Some((package, path));
            }
        }
    })?;
    let (_, path) = found.ok_or("it names no package document")?;
    resolve("", &path, |_| true).ok_or_else(|| format!("`{path}` is not inside of the EPUB"))
}

/// An item of the manifest.
pub struct Item {
    /// From the root of the EPUB.
    pub path: String,
    pub media_type: String,
}

/// What the package document says.
#[derive(Default)]
pub struct Package {
    /// The pages in reading order. An `Err` is one the manifest does not have, or that is not
    /// inside of the EPUB, by the name it was given.
    pub spine: Vec<Result<String, String>>,
    /// Of each page in the spine, where the package says one.
    pub layouts: Vec<Option<PageLayout>>,
    pub manifest: Vec<Item>,
    /// Its unique identifier, which fonts are scrambled with.
    pub identifier: Option<String>,
    /// The first language of the book.
    pub language: Option<String>,
}

/// How a page is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageLayout {
    /// The text goes on as many pages as it needs.
    Reflowable,
    /// One page with a size of its own.
    Fixed,
    /// A part of one long strip.
    Roll,
}

/// What can be a page. Others in the spine have a `fallback`.
fn is_page(media_type: &str) -> bool {
    media_type.is_empty()
        || media_type.starts_with("image/")
        || matches!(
            media_type,
            "application/xhtml+xml" | "text/html" | "text/x-oeb1-document"
        )
}

/// Reads the package document, which is at `path` in the EPUB.
pub fn read_package(
    text: &str,
    path: &str,
    exists: impl Fn(&str) -> bool,
) -> Result<Package, String> {
    let mut package = Package::default();
    // By its `id`: where an item is or what it is called, its type and what to take instead of it.
    let mut ids = HashMap::new();
    let mut order = Vec::new();
    let mut unique = None;
    let mut inside: Option<(&str, bool)> = None;
    let (mut layout, mut scrolls) = (None, false);
    scan(text, |around, node| {
        let (name, attributes, empty) = match node {
            Node::Element {
                name,
                attributes,
                empty,
                ..
            } => (name, attributes, empty),
            Node::Text(text) => {
                let text = unescape(text);
                let text = text.trim();
                match inside {
                    _ if text.is_empty() => {}
                    Some(("identifier", first)) if first || package.identifier.is_none() => {
                        package.identifier = Some(text.to_owned());
                    }
                    Some(("language", _)) if package.language.is_none() => {
                        package.language = Some(text.to_owned());
                    }
                    Some(("rendition:layout", _)) if layout.is_none() => {
                        layout = match text {
                            "reflowable" => Some(PageLayout::Reflowable),
                            "pre-paginated" => Some(PageLayout::Fixed),
                            "roll" => Some(PageLayout::Roll),
                            _ => layout,
                        };
                    }
                    Some(("rendition:flow", _)) => scrolls = text == "scrolled-continuous",
                    _ => {}
                }
                return;
            }
            Node::End { .. } => {
                inside = None;
                return;
            }
            Node::Reference(_) => return,
        };
        match (around.last(), name) {
            (None, "package") => unique = get(attributes, "unique-identifier"),
            (Some(&"metadata"), "identifier") => {
                let id = get(attributes, "id");
                inside = Some(("identifier", id.is_some() && id == unique));
            }
            (Some(&"metadata"), "language") => inside = Some(("language", false)),
            (Some(&"metadata"), "meta") => {
                let property = get(attributes, "property").unwrap_or_default();
                inside = ["rendition:layout", "rendition:flow"]
                    .into_iter()
                    .find(|name| *name == property.trim())
                    .map(|name| (name, false));
                // Of books before EPUB 3.
                if get(attributes, "name").is_some_and(|name| name == "fixed-layout")
                    && get(attributes, "content").is_some_and(|content| content == "true")
                {
                    layout.get_or_insert(PageLayout::Fixed);
                }
            }
            (Some(&"manifest"), "item") => {
                let Some(href) = get(attributes, "href") else {
                    return;
                };
                let found = resolve(path, &href, &exists);
                let media_type = get(attributes, "media-type").unwrap_or_default();
                if let Some(found) = &found {
                    package.manifest.push(Item {
                        path: found.clone(),
                        media_type: media_type.clone(),
                    });
                }
                if let Some(id) = get(attributes, "id") {
                    let fallback = get(attributes, "fallback");
                    ids.insert(id, (found.ok_or(href), media_type, fallback));
                }
            }
            (Some(&"spine"), "itemref") => {
                let Some(id) = get(attributes, "idref") else {
                    return;
                };
                let properties = get(attributes, "properties").unwrap_or_default();
                let own = properties.split_whitespace().find_map(|one| match one {
                    "rendition:layout-pre-paginated" => Some(PageLayout::Fixed),
                    "rendition:layout-reflowable" => Some(PageLayout::Reflowable),
                    _ => None,
                });
                order.push((id, own));
            }
            _ => {}
        }
        if empty {
            inside = None;
        }
    })?;

    // Publishers in Japan made rolls like this before there was a word for them.
    if layout == Some(PageLayout::Fixed) && scrolls {
        layout = Some(PageLayout::Roll);
    }
    for (id, own) in order {
        package.layouts.push(match layout {
            // It is for all pages.
            Some(PageLayout::Roll) => layout,
            _ => own.or(layout),
        });
        let mut found = ids.get(&id);
        // A chain can lead back to its start.
        for _ in 0..ids.len() {
            let Some((_, media_type, Some(fallback))) = found else {
                break;
            };
            if is_page(media_type) {
                break;
            }
            found = ids.get(fallback).or(found);
        }
        let found = found.map(|(path, ..)| path.clone());
        package.spine.push(found.unwrap_or(Err(id)));
    }
    Ok(package)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_says_how_its_pages_are_shown() {
        use PageLayout::{Fixed, Reflowable, Roll};
        let read = |metadata: &str, spine: &str| {
            let text = format!(
                "<package unique-identifier=\"u\"><metadata>{metadata}</metadata><manifest>\
                 <item id=\"a\" href=\"a.xhtml\" media-type=\"application/xhtml+xml\"/>\
                 <item id=\"b\" href=\"b.json\" media-type=\"application/json\" fallback=\"c\"/>\
                 <item id=\"c\" href=\"c.xml\" media-type=\"text/xml\" fallback=\"a\"/>\
                 <item id=\"d\" href=\"d.xml\" media-type=\"text/xml\" fallback=\"d\"/>\
                 </manifest><spine>{spine}</spine></package>"
            );
            read_package(&text, "content.opf", |_| true).unwrap()
        };
        let meta = |name: &str, value: &str| format!("<meta property=\"{name}\">{value}</meta>");
        let spine = "<itemref idref=\"a\"/>\
            <itemref idref=\"b\" properties=\"page-spread-left rendition:layout-pre-paginated\"/>\
            <itemref idref=\"d\" properties=\"rendition:layout-reflowable\"/><itemref idref=\"x\"/>";
        let fixed = meta("rendition:layout", " pre-paginated ");
        let scrolls = meta("rendition:flow", "scrolled-continuous");
        let old = "<meta name=\"fixed-layout\" content=\"true\"/>";
        for (metadata, first, others) in [
            ("", None, [Some(Fixed), Some(Reflowable)]),
            (&fixed, Some(Fixed), [Some(Fixed), Some(Reflowable)]),
            (old, Some(Fixed), [Some(Fixed), Some(Reflowable)]),
            (&scrolls, None, [Some(Fixed), Some(Reflowable)]),
            (&format!("{fixed}{scrolls}"), Some(Roll), [Some(Roll); 2]),
            (
                &meta("rendition:layout", "roll"),
                Some(Roll),
                [Some(Roll); 2],
            ),
        ] {
            let package = read(metadata, spine);
            let expected = [first, others[0], others[1], first];
            assert_eq!(package.layouts, expected, "{metadata}");
            // One that cannot be shown is replaced, but not for ever.
            let pages = ["a.xhtml", "a.xhtml", "d.xml"].map(|path| Ok(path.to_owned()));
            assert_eq!(package.spine[..3], pages);
            assert_eq!(package.spine[3], Err("x".to_owned()));
        }
        let names = "<dc:identifier>1</dc:identifier><dc:identifier id=\"u\"> 2 </dc:identifier>\
            <dc:identifier>3</dc:identifier><dc:language/><dc:title>x</dc:title>\
            <dc:language>ja</dc:language><dc:language>en</dc:language>";
        let package = read(names, "");
        assert_eq!(package.identifier.as_deref(), Some("2"));
        assert_eq!(package.language.as_deref(), Some("ja"));
    }
}
