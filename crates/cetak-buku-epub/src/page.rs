//! What is on a page, without laying it out.

use crate::text::decode;
use crate::xml::{Node, get, scan, unescape};

/// What a page shows.
pub enum Shown {
    /// The `src` of an `img`, or the link of an `image` in an `svg`.
    Image(String),
    /// An `svg` that stands for an image that is not there.
    Placeholder,
}

/// What [`read_page`] found.
#[derive(Default)]
pub struct Page {
    /// In the order they are on the page.
    pub shown: Vec<Shown>,
    /// Whether the page says anything outside of its `head`.
    pub text: bool,
}

/// Finds the images of a page, and whether it has text.
pub fn read_page(data: &[u8]) -> Result<Page, String> {
    let text = decode(data).ok_or("it is not UTF-8 or UTF-16")?.text;
    let mut page = Page::default();
    // How deep the placeholder that is open is, whose images do not count.
    let mut placeholder = None;
    scan(&text, |around, node| {
        let hidden = around
            .iter()
            .any(|&name| matches!(name, "head" | "script" | "style"));
        match node {
            Node::Element {
                name,
                attributes,
                empty,
                ..
            } => {
                if placeholder.is_some_and(|depth| around.len() > depth) {
                    return;
                }
                placeholder = None;
                let link = match name {
                    "img" => get(attributes, "src"),
                    "image" if around.contains(&"svg") => {
                        get(attributes, "xlink:href").or_else(|| get(attributes, "href"))
                    }
                    "svg" if get(attributes, "data-placeholder-src").is_some() => {
                        page.shown.push(Shown::Placeholder);
                        placeholder = (!empty).then_some(around.len());
                        None
                    }
                    _ => None,
                };
                // Neither nothing nor `#part` is an image.
                let link =
                    link.filter(|link| !matches!(link.trim().chars().next(), None | Some('#')));
                page.shown.extend(link.map(Shown::Image));
            }
            Node::Text(found) => {
                page.text |= !hidden && !around.is_empty() && !found.trim().is_empty();
            }
            Node::Reference(entity) => {
                let found = unescape(&format!("&{entity};"));
                page.text |= !hidden && !found.trim().is_empty();
            }
            Node::End { .. } => {}
        }
    })?;
    Ok(page)
}

/// The link of the image of a page that shows nothing else.
pub fn only_image(text: &str) -> Option<String> {
    let mut links = Vec::new();
    let mut other = false;
    scan(text, |around, node| {
        let hidden = |name: &str| matches!(name, "head" | "script" | "style" | "title");
        if around.iter().any(|&name| hidden(name)) {
            return;
        }
        match node {
            Node::Element {
                name, attributes, ..
            } => match name {
                "img" => links.push(get(attributes, "src")),
                "image" => {
                    links.push(get(attributes, "href").or_else(|| get(attributes, "xlink:href")))
                }
                // Only an `svg` with an image in it gets past the check for one link.
                "a" | "base" | "body" | "br" | "div" | "figure" | "head" | "html" | "link"
                | "main" | "meta" | "p" | "picture" | "script" | "section" | "source" | "span"
                | "style" | "svg" | "title" => {}
                _ => other = true,
            },
            Node::Text(found) => other |= !found.trim().is_empty(),
            Node::Reference(entity) => {
                other |= !unescape(&format!("&{entity};")).trim().is_empty();
            }
            Node::End { .. } => {}
        }
    })
    .ok()?;
    match <[_; 1]>::try_from(links) {
        Ok([link]) if !other => link.filter(|link| !link.trim().is_empty()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(head: &str, body: &str) -> String {
        format!(
            "<?xml version=\"1.0\"?><!DOCTYPE html><html xmlns=\"http://www.w3.org/1999/xhtml\">\
             <head><title>t</title>{head}</head>\n<body>{body}</body></html>"
        )
    }

    #[test]
    fn only_a_page_with_nothing_but_one_image_is_an_image() {
        let found = |body| only_image(&page("<style>p {}</style>", body));
        for body in [
            r#"<div><a href="x"><img src="a.jpg" alt="words"/></a></div>"#,
            r#"<p>&#160; </p><!-- no --><script>words</script><img src="a.jpg"/>"#,
            r#"<svg viewBox="0 0 1 1"><title>words</title><image xlink:href="a.jpg"/></svg>"#,
        ] {
            assert_eq!(found(body).as_deref(), Some("a.jpg"), "{body}");
        }
        for body in [
            r#"<img src="a.jpg"/><p>overlay text</p>"#,
            r#"<img src="a.jpg"/>&amp;"#,
            r#"<img src="a.jpg"/><img src="b.jpg"/>"#,
            r#"<svg><image href="a.jpg"/><text/></svg>"#,
            r#"<div style="background-image: url(a.jpg)"></div>"#,
            r#"<img src=""/>"#,
            "<img/>",
        ] {
            assert_eq!(found(body), None, "{body}");
        }
    }

    #[test]
    fn a_page_has_images_and_text() {
        let found = |body: &str| {
            let found = read_page(page("", body).as_bytes()).unwrap();
            let shown = found.shown.into_iter().map(|one| match one {
                Shown::Image(link) => link,
                Shown::Placeholder => "?".into(),
            });
            (shown.collect::<Vec<_>>().join(" "), found.text)
        };
        for (body, shown, text) in [
            (
                r##"<img src="a.jpg"/><img src=""/><img src="#b"/>"##,
                "a.jpg",
                false,
            ),
            (
                r#"<svg><image xlink:href="a.jpg"/></svg><p>b</p>"#,
                "a.jpg",
                true,
            ),
            (
                r#"<svg data-placeholder-src="a"><image href="b"/></svg><img src="c"/>"#,
                "? c",
                false,
            ),
            ("<script>a</script>&nbsp;", "", false),
            ("&amp;", "", true),
        ] {
            assert_eq!(found(body), (shown.to_owned(), text), "{body}");
        }
    }
}
