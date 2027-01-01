//! Draws a document of an EPUB as pixels, without a browser.
//!
//! What it cannot draw is an error that says what and where, and never a page that looks wrong.
//!
//! It does not open files or images itself. [`Files`] finds a file of the book, and [`Images`] is for the
//! image library of whoever uses this. `examples/library/mod.rs` has all that this takes.
//!
//! # Example
//!
//! ```no_run
//! use cetak_buku::{File, Images, Options, Page, PaintError, Painter};
//!
//! fn first_page(library: impl Images + 'static) -> Result<Page, PaintError> {
//!     // Keep it for all pages of a book, as it has the fonts.
//!     let painter = Painter::new(library);
//!     let text = r#"<html xmlns="http://www.w3.org/1999/xhtml">
//!         <head><title>1</title><meta name="viewport" content="width=600, height=900"/></head>
//!         <body><p>Hello!</p></body></html>"#;
//!     // Gets the path of the document and the link in it. `Book::follow` of `cetak-buku-epub` does this.
//!     let files = |_document: &str, _link: &str| -> Option<File> { None };
//!     painter.paint("page.xhtml", text, &files, Options::default())
//! }
//! ```

#![forbid(unsafe_code)]

mod boxes;
mod calc;
mod css;
mod doc;
pub mod families;
mod font;
mod layout;
mod math;
mod pages;
mod paint;
mod pixels;
mod style;
mod svg;
mod vars;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub use crate::paint::{MAX_SIDE, Scale};
pub use crate::pixels::{Flat, Images, Picture, Pixels, Under};

use crate::css::{FontFace, Item, Rule};
use crate::doc::{Document, Kind};
use crate::font::{Fonts, TextKind};
use crate::layout::{Around, Fragment, Layout};
use crate::pixels::Loaded;
use crate::style::{FontUnit, Style};

/// How deep style sheets can import others.
const MAX_IMPORTS: usize = 8;

/// What each document has without its own rules.
const FLOWING: &str = include_str!("flowing.css");
const DEFAULTS: &str = include_str!("defaults.css");

#[derive(Debug, thiserror::Error)]
pub enum PaintError {
    #[error("the page is not valid XML: {0}")]
    NotWellFormed(String),
    #[error("{what} in {element} is not supported yet")]
    Unsupported { what: String, element: String },
    #[error("{0}")]
    Font(String),
    #[error("{0}")]
    Text(String),
    #[error("{0}")]
    File(String),
    #[error("the page does not say how large it is")]
    NoSize,
    #[error("the page is too large: {0}")]
    Size(String),
    #[error("cannot read {path}: {error}")]
    Image { path: String, error: String },
    #[error("the SVG cannot be drawn: {0}")]
    Svg(String),
    #[error("the MathML cannot be drawn: {0}")]
    Math(String),
    #[error("cannot put the page together: {0}")]
    Edit(String),
}

/// A file of the book.
pub struct File {
    /// Always the same for the same file.
    pub path: String,
    pub data: Vec<u8>,
}

/// Finds a file from the path of the document or style sheet that links to it, and the link.
pub type Files<'a> = dyn Fn(&str, &str) -> Option<File> + Sync + 'a;

/// The file that `link` is for, which can also have all of its data in it.
fn open(files: &Files, base: &str, link: &str) -> Option<File> {
    let link = link.trim();
    if !link
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
    {
        return files(base, link);
    }
    let found = data_url::DataUrl::process(link).ok()?;
    let (data, _) = found.decode_to_vec().ok()?;
    let path = link.to_owned();
    Some(File { path, data })
}

#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// The width and height of the page in CSS pixels, if the document does not say it.
    pub view: Option<(f64, f64)>,
    pub scale: Scale,
}

impl Default for Options {
    /// 300 DPI, as an inch has 96 CSS pixels.
    fn default() -> Self {
        Self {
            view: None,
            scale: Scale::Times(300.0 / 96.0),
        }
    }
}

/// A page that is drawn.
pub struct Page {
    /// The image that is all of the page, if there is one, with the pixels that it has in the book.
    pub under: Option<Arc<dyn Picture>>,
    /// What is on top of that with alpha, or all of a page without such an image. See [`Pixels::flat`]
    /// to make both one.
    pub over: Option<Pixels>,
    /// In CSS pixels.
    pub view: (f64, f64),
    /// In the order they are drawn.
    pub words: Vec<Word>,
}

/// A word and where it is, in CSS pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub text: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The pages of a document whose text goes on as many of them as it needs.
#[derive(Debug, Clone, Copy)]
pub struct Paper {
    /// In pixels.
    pub size: (u32, u32),
    /// How many pixels an inch has, which text needs to know.
    pub dpi: f64,
    /// On all sides, as a part of the width.
    pub margin: f64,
}

impl Paper {
    /// The page and what is inside of its margins, in CSS pixels, and how wide a margin is.
    fn views(&self) -> ((f64, f64), (f64, f64), f64) {
        let side = |pixels: u32| f64::from(pixels) * 96.0 / self.dpi;
        let (width, height) = (side(self.size.0), side(self.size.1));
        let margin = width * self.margin;
        let inside = |side: f64| (side - 2.0 * margin).max(1.0);
        ((width, height), (inside(width), inside(height)), margin)
    }
}

/// Draws pages. It keeps the fonts, so use one for all pages of a book, and not for two books.
pub struct Painter {
    /// The language of the book, for text that does not say its own.
    pub language: String,
    /// Makes colors black that are the dark gray of black ink on paper.
    // shortcut: not those of shapes in an SVG, which needs a pass through its paints once a book has one.
    pub fix_black: bool,
    images: Box<dyn Images>,
    fonts: Fonts,
    /// See [`Self::reuse`].
    spare: paint::Spare,
}

impl Painter {
    /// `images` is for the images in the book.
    pub fn new(images: impl Images + 'static) -> Self {
        Self {
            language: String::new(),
            fix_black: false,
            images: Box::new(images),
            fonts: Fonts::default(),
            spare: paint::Spare::default(),
        }
    }

    /// Takes the installed font `name` before the usual ones, for text whose font is not in the book.
    ///
    /// `family` is `serif`, `sans-serif`, `monospace` or `fantasy`, or the name of a font that the book asks for
    /// and does not have. Text without any font is `serif`. Each one that is added is tried after those before
    /// it, for each character, and the usual ones after them. Do it before the first page.
    pub fn use_font(&mut self, family: &str, name: &str) -> Result<(), PaintError> {
        self.fonts.use_installed(family, name)
    }

    /// The same with the file of a font, which can be a WOFF. Files with the same font in bold or slanted go
    /// together.
    pub fn use_font_file(&mut self, family: &str, data: Vec<u8>) -> Result<(), PaintError> {
        self.fonts.use_file(family, data)
    }

    /// Draws the document `text`, which is at `path` in the book.
    pub fn paint(
        &self,
        path: &str,
        text: &str,
        files: &Files,
        options: Options,
    ) -> Result<Page, PaintError> {
        self.lay_out(
            path,
            text,
            files,
            options.view,
            options.scale,
            |page, images, bg| {
                let drawn = paint::draw(
                    page,
                    images,
                    bg,
                    files,
                    (&*self.images, &self.spare),
                    options.scale,
                    false,
                )?;
                Ok(Page {
                    under: drawn.under,
                    over: drawn.over,
                    view: paint::size_on_page(page),
                    words: paint::words(page),
                })
            },
        )
    }

    /// Gives the memory of a page back that is not needed anymore, such as that of [`Flat`]. The next page is
    /// drawn in it, which takes less time and memory than to ask the system for it again.
    pub fn reuse(&self, data: Vec<u8>) {
        paint::reuse(&self.spare, data);
    }

    /// How large the image of a document is, without drawing it.
    pub fn size(
        &self,
        path: &str,
        text: &str,
        files: &Files,
        options: Options,
    ) -> Result<(u32, u32), PaintError> {
        self.lay_out(
            path,
            text,
            files,
            options.view,
            options.scale,
            |page, images, bg| paint::size(page, images, bg, options.scale),
        )
    }

    /// The path of the image that a page shows and nothing else, if it has one.
    pub fn only_image(
        &self,
        path: &str,
        text: &str,
        files: &Files,
        options: Options,
    ) -> Result<Option<String>, PaintError> {
        self.lay_out(
            path,
            text,
            files,
            options.view,
            options.scale,
            |page, images, bg| paint::only_image(page, images, bg, options.scale),
        )
    }

    /// How many pages a document needs whose text flows.
    pub fn count(
        &self,
        path: &str,
        text: &str,
        files: &Files,
        paper: &Paper,
    ) -> Result<usize, PaintError> {
        self.flow(
            path,
            text,
            files,
            paper,
            Scale::Times(paper.dpi / 96.0),
            |_, _, _, parts| Ok(parts.len()),
        )
    }

    /// Draws the pages of a document whose text flows, if `wants` says so for their number in it.
    pub fn pages(
        &self,
        path: &str,
        text: &str,
        files: &Files,
        paper: &Paper,
        wants: impl Fn(usize) -> bool,
        mut done: impl FnMut(usize, Page) -> Result<(), PaintError>,
    ) -> Result<(), PaintError> {
        let (view, _, margin) = paper.views();
        let library = (&*self.images, &self.spare);
        let scale = Scale::Width(paper.size.0);
        self.flow(
            path,
            text,
            files,
            paper,
            Scale::Width(paper.size.0),
            |column, images, bg, parts| {
                let whole = match column.style.is_vertical() {
                    true => (view.1, view.0),
                    false => view,
                };
                for (number, &part) in parts.iter().enumerate() {
                    if !wants(number) {
                        continue;
                    }
                    let page = pages::page(column, part, whole, (margin, margin));
                    let drawn = paint::draw(&page, images, bg, files, library, scale, false)?;
                    let page = Page {
                        under: drawn.under,
                        over: drawn.over,
                        view,
                        words: paint::words(&page),
                    };
                    done(number, page)?;
                }
                Ok(())
            },
        )
    }

    fn flow<T>(
        &self,
        path: &str,
        text: &str,
        files: &Files,
        paper: &Paper,
        scale: Scale,
        work: impl FnOnce(&Fragment, &[Loaded], &paint::BgMap, &[pages::Part]) -> Result<T, PaintError>,
    ) -> Result<T, PaintError> {
        let document = Document::read(text)?;
        let (view, inside, _) = paper.views();
        let flows = Some(inside);
        self.lay_out_as(
            path,
            document,
            files,
            view,
            flows,
            0,
            scale,
            |column, images, bg| {
                work(
                    column,
                    images,
                    bg,
                    &pages::parts(column, column.rect.height)?,
                )
            },
        )
    }

    fn lay_out<T>(
        &self,
        path: &str,
        text: &str,
        files: &Files,
        view: Option<(f64, f64)>,
        scale: Scale,
        work: impl FnOnce(&Fragment, &[Loaded], &paint::BgMap) -> Result<T, PaintError>,
    ) -> Result<T, PaintError> {
        let document = Document::read(text)?;
        let view = viewport(&document).or(view).ok_or(PaintError::NoSize)?;
        self.lay_out_as(path, document, files, view, None, 0, scale, work)
    }

    /// Draws another document for an `iframe`, already cut to its viewport.
    #[allow(clippy::too_many_arguments)]
    fn frame_pixels(
        &self,
        path: &str,
        files: &Files,
        src: &str,
        srcdoc: &str,
        width: f64,
        height: f64,
        scale: f64,
        depth: usize,
    ) -> Result<Pixels, PaintError> {
        let width_px = (width.max(0.0) * scale).floor().max(1.0) as usize;
        let height_px = (height.max(0.0) * scale).floor().max(1.0) as usize;
        let blank = || Pixels {
            data: vec![0; width_px * height_px * 4],
            size: (width_px as u32, height_px as u32),
        };
        if srcdoc.is_empty() && src.is_empty() {
            return Ok(blank());
        }
        let (document, inner_path, fragment) = if !srcdoc.is_empty() {
            let document = Document::read(srcdoc)?;
            let document = if document
                .element(0)
                .is_some_and(|root| root.name.eq_ignore_ascii_case("html"))
            {
                document
            } else {
                let mut markup =
                    String::from("<html xmlns=\"http://www.w3.org/1999/xhtml\"><body>");
                write_markup(&document, 0, &mut markup);
                markup.push_str("</body></html>");
                Document::read(&markup)?
            };
            (document, path.to_owned(), "")
        } else {
            let (link, fragment) = src.split_once('#').unwrap_or((src, ""));
            let file = open(files, path, link)
                .ok_or_else(|| PaintError::File(format!("the frame {src} cannot be read")))?;
            let text = String::from_utf8_lossy(&file.data).into_owned();
            (Document::read(&text)?, file.path, fragment)
        };
        let offset = if fragment.is_empty() {
            0.0
        } else {
            let target = (0..document.nodes.len()).find(|&at| {
                document.element(at).and_then(|element| element.get("id")) == Some(fragment)
            });
            match target {
                None => 0.0,
                Some(target) => {
                    let mut ancestors = HashSet::new();
                    let mut at = Some(target);
                    while let Some(cur) = at {
                        ancestors.insert(cur);
                        at = document.nodes[cur].parent;
                    }
                    self.lay_out_as(
                        &inner_path,
                        document.clone(),
                        files,
                        (width, height),
                        None,
                        depth,
                        Scale::Times(scale),
                        |page, _, _| Ok(frame_node_y(page, &ancestors).unwrap_or(0.0)),
                    )?
                }
            }
        };
        let top = offset.max(0.0);
        let full_height = height + top;
        let drawn = self.lay_out_as(
            &inner_path,
            document,
            files,
            (width, full_height),
            None,
            depth,
            Scale::Times(scale),
            |page, images, bg| {
                paint::draw(
                    page,
                    images,
                    bg,
                    files,
                    (&*self.images, &self.spare),
                    Scale::Times(scale),
                    true,
                )
                .map(|drawn| drawn.over)
            },
        )?;
        let top_px = (top * scale).round() as usize;
        let Some(pixels) = drawn else {
            return Ok(blank());
        };
        let stride = pixels.size.0 as usize * 4;
        let mut data = vec![0; width_px * height_px * 4];
        for row in 0..height_px {
            let from = top_px + row;
            if from >= pixels.size.1 as usize {
                break;
            }
            let width_here = width_px.min(pixels.size.0 as usize);
            data[row * width_px * 4..row * width_px * 4 + width_here * 4]
                .copy_from_slice(&pixels.data[from * stride..from * stride + width_here * 4]);
        }
        Ok(Pixels {
            data,
            size: (width_px as u32, height_px as u32),
        })
    }

    /// `inside` is the size that the text has on each page, if it flows.
    #[allow(clippy::too_many_arguments)]
    fn lay_out_as<T>(
        &self,
        path: &str,
        document: Document,
        files: &Files,
        view: (f64, f64),
        inside: Option<(f64, f64)>,
        depth: usize,
        scale: Scale,
        work: impl FnOnce(&Fragment, &[Loaded], &paint::BgMap) -> Result<T, PaintError>,
    ) -> Result<T, PaintError> {
        let mut sheets = Sheets {
            files,
            view,
            rules: Vec::new(),
            faces: Vec::new(),
            layers: Vec::new(),
            css: String::new(),
        };
        sheets.defaults(DEFAULTS);
        if inside.is_some() {
            sheets.defaults(FLOWING);
        }
        sheets.of_document(&document, path)?;
        let base_document = style::generate(document, &sheets.rules);
        let measure = |document: &Document, node: usize, unit: FontUnit, style: &Style| {
            let kind = TextKind {
                language: document.language(node).unwrap_or(&self.language),
                flows: inside.is_some(),
            };
            let stack = self.fonts.stack(style, kind, &sheets.faces, files);
            // One that cannot be read is an error when there is text with it.
            stack.map_or(0.0, |stack| stack[0].unit(unit, style))
        };
        // `vw` and `vh` are parts of a page without its margins, but `@media` is about all of it.
        let room = inside.unwrap_or(view);
        let mut has_containers = sheets.rules.iter().any(|rule| !rule.containers.is_empty());
        let mut containers: HashMap<usize, (f64, f64)> = HashMap::new();
        let mut base_document = Some(base_document);
        for pass in 0..5 {
            let mut document = if pass < 4 {
                base_document.as_ref().unwrap().clone()
            } else {
                base_document.take().unwrap()
            };
            let mut styles = style::styles(
                &document,
                &sheets.rules,
                room,
                &containers,
                files,
                path,
                &measure,
            )?;
            if !has_containers {
                has_containers = styles.iter().any(|s| {
                    s.as_ref()
                        .is_some_and(|s| s.container_type != style::ContainerType::Normal)
                });
            }
            style::say(&mut document, &styles, &self.language);
            let letters = style::first_letters(&document, &sheets.rules, &styles);
            if !letters.is_empty() {
                document = document.split(letters);
                styles = style::styles(
                    &document,
                    &sheets.rules,
                    room,
                    &containers,
                    files,
                    path,
                    &measure,
                )?;
            }
            style::lift(&mut document, &mut styles);
            let document = &document;
            if self.fix_black {
                style::fix_black(&mut styles);
            }
            let vertical = style::turn(document, &mut styles)?;
            let first_lines = style::first_lines(
                document,
                &sheets.rules,
                &styles,
                room,
                &containers,
                &measure,
            );
            let tables = layout::table::tables(document, &mut styles)?;
            let (width, height) = room;
            let view = if vertical {
                (height, width)
            } else {
                (width, height)
            };
            let frame_scale = match scale {
                Scale::Times(times) => times,
                Scale::Width(pixels) => f64::from(pixels) / if vertical { view.1 } else { view.0 },
            };
            let frame = |src: &str, srcdoc: &str, width: f64, height: f64| {
                if depth >= 4 {
                    return Err(PaintError::Unsupported {
                        what: "iframes inside each other more than 4 times".into(),
                        element: "<iframe>".into(),
                    });
                }
                self.frame_pixels(
                    path,
                    files,
                    src,
                    srcdoc,
                    width,
                    height,
                    frame_scale,
                    depth + 1,
                )
            };
            let book = Around {
                faces: &sheets.faces,
                css: &sheets.css,
                files,
                images: &*self.images,
                fonts: &self.fonts,
                path,
                language: &self.language,
                flows: inside.is_some(),
                first_lines: &first_lines,
                frame: Some(&frame),
            };
            let mut layout = Layout::new(document, &styles, &tables, book, view);
            let mut page = match inside {
                Some(_) => layout.column()?,
                None => layout.page()?,
            };
            if has_containers && pass < 4 {
                let mut next = HashMap::new();
                container_sizes(&page, &mut next);
                if next != containers {
                    containers = next;
                    continue;
                }
            }
            // `pages` does it for each page.
            if inside.is_none() {
                pages::mirror(&mut page);
            }
            return work(&page, &layout.images, &layout.bg_images);
        }
        unreachable!()
    }

    /// What the names that are no fonts became, such as `serif`, and what other characters needed.
    pub fn taken(&self) -> Vec<(String, String)> {
        self.fonts.taken()
    }
}

/// The size in CSS pixels that a document says it has, which one with text that flows does not.
pub fn size_of(text: &str) -> Option<(f64, f64)> {
    viewport(&Document::read(text).ok()?)
}

/// The size that a document says it has.
fn viewport(document: &Document) -> Option<(f64, f64)> {
    let root = document.element(0)?;
    if root.name == "svg" {
        let side = |name| {
            let text = root.get(name)?.trim();
            text.trim_end_matches("px").parse::<f64>().ok()
        };
        let own = side("width").zip(side("height"));
        let view_box = || layout::view_box(root.get("viewBox")).map(|[_, _, w, h]| (w, h));
        return own.or_else(view_box).filter(is_size);
    }
    let nodes = 0..document.nodes.len();
    let mut metas = nodes
        .filter_map(|at| document.element(at))
        .filter(|one| one.name == "meta" && one.get("name") == Some("viewport"));
    let content = metas.next()?.get("content")?;
    // Some have spaces around the `=`, and spaces or semicolons between the two.
    let side = |name: &str| {
        let mut parts = content
            .split([',', ';', '=', ' ', '\t', '\n', '\r'])
            .filter(|part| !part.is_empty());
        parts.find(|part| part.eq_ignore_ascii_case(name))?;
        let digits: String = parts
            .next()?
            .chars()
            .take_while(|one| one.is_ascii_digit() || *one == '.')
            .collect();
        digits.parse::<f64>().ok()
    };
    side("width").zip(side("height")).filter(is_size)
}

fn write_markup(document: &Document, at: usize, out: &mut String) {
    match &document.nodes[at].kind {
        Kind::Text(text) => out.push_str(&quick_xml::escape::escape(text)),
        Kind::Element(element) => {
            out.push('<');
            out.push_str(&element.name);
            for (name, value) in &element.attributes {
                out.push(' ');
                out.push_str(name);
                out.push_str("=\"");
                out.push_str(&quick_xml::escape::escape(value));
                out.push('"');
            }
            if document.nodes[at].children.is_empty() {
                out.push_str("/>");
            } else {
                out.push('>');
                for &child in &document.nodes[at].children {
                    write_markup(document, child, out);
                }
                out.push_str("</");
                out.push_str(&element.name);
                out.push('>');
            }
        }
    }
}

fn frame_node_y(fragment: &layout::Fragment, targets: &HashSet<usize>) -> Option<f64> {
    fn walk(
        fragment: &layout::Fragment,
        targets: &HashSet<usize>,
        base_x: f64,
        base_y: f64,
    ) -> Option<f64> {
        let x = base_x + fragment.rect.x;
        let y = base_y + fragment.rect.y;
        let mut found = fragment
            .node
            .filter(|node| targets.contains(node))
            .map(|_| y);
        for piece in &fragment.pieces {
            let child = match piece {
                layout::Piece::Block(child) | layout::Piece::Atom(child) => child,
                layout::Piece::Turned(_, child) => child,
                _ => continue,
            };
            if let Some(deeper) = walk(child, targets, x, y) {
                found = Some(deeper);
            }
        }
        found
    }
    walk(fragment, targets, 0.0, 0.0)
}

fn container_sizes(fragment: &layout::Fragment, out: &mut HashMap<usize, (f64, f64)>) {
    if let Some(node) = fragment.node
        && fragment.style.container_type != style::ContainerType::Normal
    {
        let border = fragment.style.border();
        let padding = fragment.style.padding(fragment.rect.width);
        let inline =
            (fragment.rect.width - border[1] - border[3] - padding[1] - padding[3]).max(0.0);
        let block =
            (fragment.rect.height - border[0] - border[2] - padding[0] - padding[2]).max(0.0);
        let size = if fragment.style.is_vertical() {
            (block, inline)
        } else {
            (inline, block)
        };
        out.insert(node, size);
    }
    for piece in &fragment.pieces {
        match piece {
            layout::Piece::Block(child)
            | layout::Piece::Atom(child)
            | layout::Piece::Turned(_, child) => container_sizes(child, out),
            _ => {}
        }
    }
}

fn is_size(&(width, height): &(f64, f64)) -> bool {
    let most = f64::from(paint::MAX_SIDE);
    [width, height]
        .iter()
        .all(|side| (1.0..=most).contains(side))
}

struct Sheets<'a> {
    files: &'a Files<'a>,
    view: (f64, f64),
    rules: Vec<Rule>,
    faces: Vec<FontFace>,
    layers: Vec<String>,
    css: String,
}

impl Sheets<'_> {
    fn defaults(&mut self, text: &str) {
        for item in css::sheet(text, "", self.view) {
            if let Item::Rule(rule) = item {
                self.rules.push(Rule { origin: 0, ..rule });
            }
        }
    }

    fn of_document(&mut self, document: &Document, path: &str) -> Result<(), PaintError> {
        for at in 0..document.nodes.len() {
            let Some(element) = document.element(at) else {
                continue;
            };
            let media = element.get("media").unwrap_or_default();
            if !css::is_for(media, self.view) {
                continue;
            }
            if element.name == "style" {
                self.add(&document.text(at), path, 0)?;
            } else if element.name == "link" {
                let mut kinds = element.get("rel").unwrap_or_default().split_whitespace();
                let is_sheet = |kind: &str| kind.eq_ignore_ascii_case("stylesheet");
                let alternate = |kind: &str| kind.eq_ignore_ascii_case("alternate");
                if kinds.clone().any(is_sheet) && !kinds.any(alternate) {
                    self.link(path, element.get("href").unwrap_or_default(), 0)?;
                }
            }
        }
        Ok(())
    }

    /// A style sheet that is not there changes nothing in a browser, but the page would look wrong.
    fn link(&mut self, base: &str, link: &str, depth: usize) -> Result<(), PaintError> {
        let missing = || PaintError::File(format!("the style sheet {link} cannot be read"));
        let file = open(self.files, base, link).ok_or_else(missing)?;
        let text = String::from_utf8_lossy(&file.data);
        self.add(text.trim_start_matches('\u{FEFF}'), &file.path, depth)
    }

    fn add(&mut self, text: &str, base: &str, depth: usize) -> Result<(), PaintError> {
        self.css.push_str(text);
        self.css.push('\n');
        for item in css::sheet_in(text, base, self.view, &mut self.layers) {
            match item {
                Item::Rule(rule) => self.rules.push(rule),
                Item::Font(face) => self.faces.push(face),
                Item::Import(link) if depth < MAX_IMPORTS => self.link(base, &link, depth + 1)?,
                Item::Import(link) => {
                    return Err(PaintError::File(format!(
                        "the style sheet {link} is imported too deep"
                    )));
                }
                Item::Unsupported(name) => {
                    return Err(PaintError::Unsupported {
                        what: format!("`@{name}`"),
                        element: base.to_owned(),
                    });
                }
            }
        }
        Ok(())
    }
}
