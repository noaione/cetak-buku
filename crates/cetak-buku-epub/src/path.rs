//! Links between the files of a book.

use std::path::Path;

/// Where `href`, as written in the document `base`, leads inside the EPUB. `base` and the result
/// are paths from the root of the EPUB with `/` between their parts.
///
/// Nothing is given for a link to somewhere else, or for a path that would leave the EPUB. An
/// empty path, such as `#top`, leads to `base`.
pub fn resolve(base: &str, href: &str, exists: impl Fn(&str) -> bool) -> Option<String> {
    let href = href.trim();
    let path = href.split(['#', '?']).next().unwrap_or_default();
    let scheme = path.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    });
    if scheme || path.starts_with("//") {
        return None;
    }
    let path = percent_decode(path).replace('\\', "/");
    if path.is_empty() {
        return Some(base.to_owned());
    }
    if let Some(from_root) = path.strip_prefix('/') {
        return normalize(from_root);
    }
    let folder = base.rsplit_once('/').map_or("", |(folder, _)| folder);
    let found = normalize(&format!("{folder}/{path}"))?;
    // Some books write `OEBPS/x` in `OEBPS/content.opf` and mean a path from the root.
    let top = base.split_once('/').map(|(top, _)| top);
    if top.is_some() && path.split_once('/').map(|(top, _)| top) == top && !exists(&found) {
        let from_root = normalize(&path)?;
        if exists(&from_root) {
            return Some(from_root);
        }
    }
    Some(found)
}

/// Removes `.` and `..`. Nothing is given if the path leaves the root, or has a part that is not
/// a plain file name, such as `C:x` on Windows.
fn normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ if part.contains('\0') || Path::new(part).file_name()? != part => return None,
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn percent_decode(text: &str) -> String {
    let digit = |byte: Option<&u8>| byte.and_then(|&byte| char::from(byte).to_digit(16));
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        match (byte, digit(bytes.get(at + 1)), digit(bytes.get(at + 2))) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                at += 3;
            }
            _ => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_stay_inside() {
        let base = "OEBPS/Text/p.xhtml";
        let found = |href| resolve(base, href, |_| false);
        for (href, path) in [
            ("../Images/%E8%A1%A8%201.png?a#b", "OEBPS/Images/表 1.png"),
            ("./a%zz.png", "OEBPS/Text/a%zz.png"),
            ("/b.png", "b.png"),
            ("#top", base),
        ] {
            assert_eq!(found(href).as_deref(), Some(path), "{href}");
        }
        for href in [
            "../../../a.png",
            "%2e%2e/%2e%2e/..%2fa.png",
            "http://a/b.png",
            "data:image/png;base64,AA",
            "//server/a.png",
        ] {
            assert_eq!(found(href), None, "{href}");
        }
        // Only where the normal place is empty and the other one is not.
        let package = "OEBPS/content.opf";
        let from_root = |there: &str| resolve(package, "OEBPS/a.png", |path| path == there);
        assert_eq!(from_root("OEBPS/a.png").as_deref(), Some("OEBPS/a.png"));
        assert_eq!(
            from_root("OEBPS/OEBPS/a.png").as_deref(),
            Some("OEBPS/OEBPS/a.png")
        );
        assert_eq!(from_root("").as_deref(), Some("OEBPS/OEBPS/a.png"));
    }
}
