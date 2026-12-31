//! A walk through XML and XHTML that says where each tag is, so that a document can be changed without writing
//! all of it again.

use std::ops::Range;

use quick_xml::escape;
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;

pub struct Attribute<'a> {
    /// With its prefix, such as `xlink:href`.
    pub name: &'a str,
    /// As it is written, with its entities.
    pub raw: &'a str,
    /// Where `raw` starts.
    pub at: usize,
}

impl Attribute<'_> {
    pub fn value(&self) -> String {
        unescape(self.raw)
    }
}

/// With the entities of XML and of HTML, such as `&nbsp;`. An unknown one keeps the text as it is.
pub fn unescape(raw: &str) -> String {
    escape::unescape_with(raw, escape::resolve_html5_entity)
        .map_or_else(|_| raw.to_owned(), |text| text.into_owned())
}

/// A piece of a document. Comments and the like are not among them.
pub enum Node<'a, 'b> {
    /// A start tag, or an empty one.
    Element {
        name: &'a str,
        attributes: &'b [Attribute<'a>],
        tag: Range<usize>,
        empty: bool,
    },
    /// An end tag.
    End {
        name: &'a str,
        tag: Range<usize>,
    },
    Text(&'a str),
    /// An entity, without `&` and `;`.
    Reference(&'a str),
}

/// Walks through XML or XHTML. `visit` also gets the elements around each node, without prefixes,
/// the outermost first.
///
/// It takes what a browser would let pass, such as tags that are not closed. Entities are never
/// expanded, and nothing outside the document is read.
pub fn scan<'a>(
    text: &'a str,
    mut visit: impl FnMut(&[&'a str], Node<'a, '_>),
) -> Result<(), String> {
    let mut reader = Reader::from_str(text);
    let config = reader.config_mut();
    config.allow_dangling_amp = true;
    config.allow_unmatched_ends = true;
    config.check_end_names = false;
    let mut around: Vec<&'a str> = Vec::new();
    // Everything the reader gives is a part of `text`.
    let part = |part: &str| {
        let at = part.as_ptr() as usize - text.as_ptr() as usize;
        &text[at..at + part.len()]
    };
    let local = |name: &'a str| name.rsplit(':').next().unwrap_or(name);
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event().map_err(|error| error.to_string())?;
        let tag = start..reader.buffer_position() as usize;
        let empty = matches!(event, Event::Empty(_));
        match &event {
            Event::Start(element) | Event::Empty(element) => {
                let name = local(part(element.name().as_ref()));
                let attributes = attributes(element, text)?;
                let attributes = &attributes;
                let node = Node::Element {
                    name,
                    attributes,
                    tag,
                    empty,
                };
                visit(&around, node);
                if !empty {
                    around.push(name);
                }
            }
            Event::End(element) => {
                let name = local(part(element.name().as_ref()));
                if let Some(at) = around.iter().rposition(|&open| open == name) {
                    around.truncate(at);
                    visit(&around, Node::End { name, tag });
                }
            }
            Event::Text(found) => visit(&around, Node::Text(part(found))),
            Event::CData(found) => visit(&around, Node::Text(part(found))),
            Event::GeneralRef(found) => visit(&around, Node::Reference(part(found))),
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

fn attributes<'a>(element: &BytesStart, text: &'a str) -> Result<Vec<Attribute<'a>>, String> {
    let span = |part: &str| {
        let at = part.as_ptr() as usize - text.as_ptr() as usize;
        (&text[at..at + part.len()], at)
    };
    element
        .html_attributes()
        .with_checks(false)
        .map(|attribute| {
            let attribute = attribute.map_err(|error| error.to_string())?;
            let (name, _) = span(attribute.key.as_ref());
            // One without a value is given an empty one that is not part of the text.
            let (raw, at) = match attribute.value.is_empty() {
                true => ("", 0),
                false => span(&attribute.value),
            };
            Ok(Attribute { name, raw, at })
        })
        .collect()
}

/// The value of an attribute, by its name with the prefix.
pub fn get(attributes: &[Attribute], name: &str) -> Option<String> {
    attributes
        .iter()
        .find(|attribute| attribute.name == name)
        .map(Attribute::value)
}
