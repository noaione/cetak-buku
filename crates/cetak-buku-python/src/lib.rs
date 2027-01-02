//! cetak-buku native module: EPUB reading and pure-Rust page rendering.
//!
//! The Python-facing API lives in the `cetak_buku` package; this module
//! validates arguments and delegates work to `cetak-buku` and `cetak-buku-epub`
//! with the GIL released.

mod errors;
mod library;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use cetak_buku::{File as BookFile, Options, Page as DrawnPage, Paper, Scale};
use cetak_buku_epub::{Book as InnerBook, PageLayout};
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict};

use crate::library::{FlatImage, Library, flatten, save_pixels};

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn layout_name(layout: PageLayout) -> &'static str {
    match layout {
        PageLayout::Reflowable => "reflowable",
        PageLayout::Fixed => "fixed",
        PageLayout::Roll => "roll",
    }
}

/// An item in the EPUB manifest.
#[pyclass(frozen, module = "cetak_buku._cetak_buku", name = "ManifestItem")]
#[derive(Clone)]
pub(crate) struct PyManifestItem {
    #[pyo3(get)]
    path: String,
    #[pyo3(get)]
    media_type: String,
}

#[pymethods]
impl PyManifestItem {
    fn __repr__(&self) -> String {
        format!(
            "ManifestItem(path={:?}, media_type={:?})",
            self.path, self.media_type
        )
    }
}

/// A word drawn on a page and its position in CSS pixels.
#[pyclass(frozen, module = "cetak_buku._cetak_buku", name = "Word")]
#[derive(Clone)]
pub(crate) struct PyWord {
    #[pyo3(get)]
    text: String,
    #[pyo3(get)]
    x: f64,
    #[pyo3(get)]
    y: f64,
    #[pyo3(get)]
    width: f64,
    #[pyo3(get)]
    height: f64,
}

#[pymethods]
impl PyWord {
    fn __repr__(&self) -> String {
        format!(
            "Word(text={:?}, x={}, y={}, width={}, height={})",
            self.text, self.x, self.y, self.width, self.height
        )
    }
}

/// A rendered page with flattened row-major pixels and word positions.
#[pyclass(frozen, module = "cetak_buku._cetak_buku", name = "Page")]
pub(crate) struct PyPage {
    pixels: Vec<u8>,
    size: (u32, u32),
    channels: usize,
    #[pyo3(get)]
    view: (f64, f64),
    words: Vec<PyWord>,
}

impl PyPage {
    fn from_drawn(page: DrawnPage) -> PyResult<Self> {
        let view = page.view;
        let words = page
            .words
            .iter()
            .map(|word| PyWord {
                text: word.text.clone(),
                x: word.x,
                y: word.y,
                width: word.width,
                height: word.height,
            })
            .collect();
        let FlatImage {
            pixels,
            size,
            channels,
        } = flatten(&page).map_err(errors::ImageError::new_err)?;
        Ok(Self {
            pixels,
            size,
            channels,
            view,
            words,
        })
    }
}

#[pymethods]
impl PyPage {
    #[getter]
    fn size(&self) -> (u32, u32) {
        self.size
    }

    #[getter]
    fn width(&self) -> u32 {
        self.size.0
    }

    #[getter]
    fn height(&self) -> u32 {
        self.size.1
    }

    #[getter]
    fn channels(&self) -> usize {
        self.channels
    }

    #[getter]
    fn words(&self) -> Vec<PyWord> {
        self.words.clone()
    }

    /// Returns flattened row-major pixel bytes (`L8`, `RGB8`, or `RGBA8`).
    fn to_bytes<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
        PyBytes::new(py, &self.pixels)
    }

    /// Saves the page image as a PNG file at `path`.
    fn save(&self, py: Python<'_>, path: PathBuf) -> PyResult<()> {
        let data = self.pixels.clone();
        let size = self.size;
        let channels = self.channels;
        py.detach(|| save_pixels(data, size, channels, &path))
            .map_err(errors::ImageError::new_err)
    }

    fn __repr__(&self) -> String {
        format!(
            "Page(size={:?}, channels={}, view={:?}, words={})",
            self.size,
            self.channels,
            self.view,
            self.words.len()
        )
    }
}

/// An opened EPUB zip archive.
#[pyclass(module = "cetak_buku._cetak_buku", name = "Book")]
pub(crate) struct PyBook {
    inner: Arc<Mutex<InnerBook>>,
    #[pyo3(get)]
    package_path: String,
    #[pyo3(get)]
    identifier: Option<String>,
    #[pyo3(get)]
    language: Option<String>,
    spine: Vec<Option<String>>,
    missing_spine: Vec<(usize, String)>,
    layouts: Vec<Option<&'static str>>,
    manifest: Vec<PyManifestItem>,
}

#[pymethods]
impl PyBook {
    #[staticmethod]
    fn open(py: Python<'_>, path: PathBuf) -> PyResult<Self> {
        let book = py.detach(|| InnerBook::open(&path)).map_err(errors::epub)?;
        let package_path = book.package_path.clone();
        let identifier = book.package.identifier.clone();
        let language = book.package.language.clone();
        let mut spine = Vec::with_capacity(book.package.spine.len());
        let mut missing_spine = Vec::new();
        for (index, item) in book.package.spine.iter().enumerate() {
            match item {
                Ok(path) => spine.push(Some(path.clone())),
                Err(name) => {
                    missing_spine.push((index, name.clone()));
                    spine.push(None);
                }
            }
        }
        let layouts = book
            .package
            .layouts
            .iter()
            .map(|one| one.map(layout_name))
            .collect();
        let manifest = book
            .package
            .manifest
            .iter()
            .map(|item| PyManifestItem {
                path: item.path.clone(),
                media_type: item.media_type.clone(),
            })
            .collect();
        Ok(Self {
            inner: Arc::new(Mutex::new(book)),
            package_path,
            identifier,
            language,
            spine,
            missing_spine,
            layouts,
            manifest,
        })
    }

    #[getter]
    fn spine(&self) -> Vec<Option<String>> {
        self.spine.clone()
    }

    #[getter]
    fn missing_spine(&self) -> Vec<(usize, String)> {
        self.missing_spine.clone()
    }

    #[getter]
    fn layouts(&self) -> Vec<Option<&'static str>> {
        self.layouts.clone()
    }

    #[getter]
    fn manifest(&self) -> Vec<PyManifestItem> {
        self.manifest.clone()
    }

    fn has(&self, name: &str) -> bool {
        lock(&self.inner).has(name)
    }

    fn names(&self) -> HashSet<String> {
        lock(&self.inner).names()
    }

    fn stamp(&self, name: &str) -> Option<(u64, u32)> {
        lock(&self.inner).stamp(name)
    }

    fn read<'py>(&self, py: Python<'py>, name: &str) -> PyResult<Option<Bound<'py, PyBytes>>> {
        let inner = Arc::clone(&self.inner);
        let data = py
            .detach(|| lock(&inner).read(name))
            .map_err(errors::epub)?;
        Ok(data.map(|bytes| PyBytes::new(py, &bytes)))
    }

    fn text(&self, py: Python<'_>, name: &str) -> PyResult<String> {
        let inner = Arc::clone(&self.inner);
        py.detach(|| lock(&inner).text(name)).map_err(errors::epub)
    }

    fn follow<'py>(
        &self,
        py: Python<'py>,
        base: &str,
        link: &str,
    ) -> PyResult<Option<(String, Bound<'py, PyBytes>)>> {
        let inner = Arc::clone(&self.inner);
        let found = py
            .detach(|| lock(&inner).follow(base, link))
            .map_err(errors::epub)?;
        Ok(found.map(|(path, data)| (path, PyBytes::new(py, &data))))
    }

    fn is_protected(&self, name: &str) -> bool {
        lock(&self.inner).is_protected(name)
    }

    fn __repr__(&self) -> String {
        format!(
            "Book(package_path={:?}, spine={}, language={:?})",
            self.package_path,
            self.spine.len(),
            self.language
        )
    }
}

enum FilesSource {
    None,
    Book(Arc<Mutex<InnerBook>>),
    Callback(Py<PyAny>),
}

impl FilesSource {
    fn from_py(py: Python<'_>, files: Option<&Bound<'_, PyAny>>) -> PyResult<Self> {
        let Some(files) = files else {
            return Ok(Self::None);
        };
        if files.is_none() {
            return Ok(Self::None);
        }
        if let Ok(book) = files.cast::<PyBook>() {
            return Ok(Self::Book(Arc::clone(&book.borrow().inner)));
        }
        if files.is_callable() {
            return Ok(Self::Callback(files.clone().unbind()));
        }
        let _ = py;
        Err(PyTypeError::new_err(
            "files must be None, a Book instance, or a callable (document, link) -> (path, bytes) | bytes | None",
        ))
    }

    fn run<T: Send>(
        &self,
        py: Python<'_>,
        work: impl FnOnce(&cetak_buku::Files<'_>) -> Result<T, cetak_buku::PaintError> + Send,
    ) -> PyResult<T> {
        let callback_err: Mutex<Option<PyErr>> = Mutex::new(None);
        let resolver = |base: &str, link: &str| -> Option<BookFile> {
            match self {
                Self::None => None,
                Self::Book(book) => {
                    let (path, data) = lock(book).follow(base, link).ok()??;
                    Some(BookFile { path, data })
                }
                Self::Callback(cb) => {
                    if lock(&callback_err).is_some() {
                        return None;
                    }
                    let result = Python::attach(|py| -> PyResult<Option<BookFile>> {
                        let out = cb.bind(py).call1((base, link))?;
                        if out.is_none() {
                            return Ok(None);
                        }
                        if let Ok(data) = out.extract::<Vec<u8>>() {
                            return Ok(Some(BookFile {
                                path: link.to_owned(),
                                data,
                            }));
                        }
                        let (path, data): (String, Vec<u8>) = out.extract()?;
                        Ok(Some(BookFile { path, data }))
                    });
                    match result {
                        Ok(found) => found,
                        Err(err) => {
                            lock(&callback_err).get_or_insert(err);
                            None
                        }
                    }
                }
            }
        };
        let result = py.detach(|| work(&resolver));
        if let Some(err) = lock(&callback_err).take() {
            return Err(err);
        }
        result.map_err(|err| errors::paint(py, err))
    }
}

/// Fixed-page rendering options.
#[pyclass(frozen, module = "cetak_buku._cetak_buku", name = "Options")]
#[derive(Clone, Copy)]
pub(crate) struct PyOptions {
    #[pyo3(get)]
    view: Option<(f64, f64)>,
    scale: Scale,
}

#[pymethods]
impl PyOptions {
    #[new]
    #[pyo3(signature = (*, view = None, scale = None, width = None))]
    fn new(view: Option<(f64, f64)>, scale: Option<f64>, width: Option<u32>) -> PyResult<Self> {
        let scale = match (scale, width) {
            (Some(_), Some(_)) => {
                return Err(PyValueError::new_err(
                    "pass either scale or width, not both",
                ));
            }
            (Some(times), None) => Scale::Times(times),
            (None, Some(width)) => Scale::Width(width),
            (None, None) => Options::default().scale,
        };
        Ok(Self { view, scale })
    }

    #[getter]
    fn scale(&self) -> Option<f64> {
        match self.scale {
            Scale::Times(times) => Some(times),
            Scale::Width(_) => None,
        }
    }

    #[getter]
    fn width(&self) -> Option<u32> {
        match self.scale {
            Scale::Width(width) => Some(width),
            Scale::Times(_) => None,
        }
    }

    fn __repr__(&self) -> String {
        format!(
            "Options(view={:?}, scale={:?}, width={:?})",
            self.view,
            self.scale(),
            self.width()
        )
    }
}

impl PyOptions {
    fn to_inner(self) -> Options {
        Options {
            view: self.view,
            scale: self.scale,
        }
    }
}

/// Page geometry for reflowable documents.
#[pyclass(frozen, module = "cetak_buku._cetak_buku", name = "Paper")]
#[derive(Clone, Copy)]
pub(crate) struct PyPaper {
    #[pyo3(get)]
    size: (u32, u32),
    #[pyo3(get)]
    dpi: f64,
    #[pyo3(get)]
    margin: f64,
}

#[pymethods]
impl PyPaper {
    #[new]
    #[pyo3(signature = (size, dpi = 300.0, margin = 0.08))]
    fn new(size: (u32, u32), dpi: f64, margin: f64) -> Self {
        Self { size, dpi, margin }
    }

    fn __repr__(&self) -> String {
        format!(
            "Paper(size={:?}, dpi={}, margin={})",
            self.size, self.dpi, self.margin
        )
    }
}

impl PyPaper {
    fn to_inner(self) -> Paper {
        Paper {
            size: self.size,
            dpi: self.dpi,
            margin: self.margin,
        }
    }
}

/// Renders EPUB documents to pixels. Reuse one `Painter` for all pages of a book.
#[pyclass(module = "cetak_buku._cetak_buku", name = "Painter")]
pub(crate) struct PyPainter {
    inner: Mutex<cetak_buku::Painter>,
}

#[pymethods]
impl PyPainter {
    #[new]
    #[pyo3(signature = (language = "", fix_black = false))]
    fn new(language: &str, fix_black: bool) -> Self {
        let mut painter = cetak_buku::Painter::new(Library);
        painter.language = language.to_owned();
        painter.fix_black = fix_black;
        Self {
            inner: Mutex::new(painter),
        }
    }

    #[getter]
    fn language(&self) -> String {
        lock(&self.inner).language.clone()
    }

    #[setter]
    fn set_language(&self, value: String) {
        lock(&self.inner).language = value;
    }

    #[getter]
    fn fix_black(&self) -> bool {
        lock(&self.inner).fix_black
    }

    #[setter]
    fn set_fix_black(&self, value: bool) {
        lock(&self.inner).fix_black = value;
    }

    fn use_font(&self, py: Python<'_>, family: &str, name: &str) -> PyResult<()> {
        py.detach(|| lock(&self.inner).use_font(family, name))
            .map_err(|err| errors::paint(py, err))
    }

    fn use_font_file(&self, py: Python<'_>, family: &str, data: Vec<u8>) -> PyResult<()> {
        py.detach(|| lock(&self.inner).use_font_file(family, data))
            .map_err(|err| errors::paint(py, err))
    }

    fn taken(&self) -> Vec<(String, String)> {
        lock(&self.inner).taken()
    }

    #[pyo3(signature = (path, text, files = None, options = None))]
    fn paint(
        &self,
        py: Python<'_>,
        path: &str,
        text: &str,
        files: Option<&Bound<'_, PyAny>>,
        options: Option<PyRef<'_, PyOptions>>,
    ) -> PyResult<PyPage> {
        let options = options.map_or_else(Options::default, |one| one.to_inner());
        let source = FilesSource::from_py(py, files)?;
        let page = source.run(py, |resolver| {
            lock(&self.inner).paint(path, text, resolver, options)
        })?;
        PyPage::from_drawn(page)
    }

    #[pyo3(signature = (path, text, files = None, options = None))]
    fn size(
        &self,
        py: Python<'_>,
        path: &str,
        text: &str,
        files: Option<&Bound<'_, PyAny>>,
        options: Option<PyRef<'_, PyOptions>>,
    ) -> PyResult<(u32, u32)> {
        let options = options.map_or_else(Options::default, |one| one.to_inner());
        let source = FilesSource::from_py(py, files)?;
        source.run(py, |resolver| {
            lock(&self.inner).size(path, text, resolver, options)
        })
    }

    #[pyo3(signature = (path, text, files = None, options = None))]
    fn only_image(
        &self,
        py: Python<'_>,
        path: &str,
        text: &str,
        files: Option<&Bound<'_, PyAny>>,
        options: Option<PyRef<'_, PyOptions>>,
    ) -> PyResult<Option<String>> {
        let options = options.map_or_else(Options::default, |one| one.to_inner());
        let source = FilesSource::from_py(py, files)?;
        source.run(py, |resolver| {
            lock(&self.inner).only_image(path, text, resolver, options)
        })
    }

    #[pyo3(signature = (path, text, paper, files = None))]
    fn count(
        &self,
        py: Python<'_>,
        path: &str,
        text: &str,
        paper: PyRef<'_, PyPaper>,
        files: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<usize> {
        let paper = paper.to_inner();
        let source = FilesSource::from_py(py, files)?;
        source.run(py, |resolver| {
            lock(&self.inner).count(path, text, resolver, &paper)
        })
    }

    #[pyo3(signature = (path, text, paper, files = None, pages = None))]
    fn pages(
        &self,
        py: Python<'_>,
        path: &str,
        text: &str,
        paper: PyRef<'_, PyPaper>,
        files: Option<&Bound<'_, PyAny>>,
        pages: Option<Vec<usize>>,
    ) -> PyResult<Vec<PyPage>> {
        let paper = paper.to_inner();
        let source = FilesSource::from_py(py, files)?;
        let picked: Option<HashSet<usize>> = pages.map(|all| all.into_iter().collect());
        let mut drawn = Vec::new();
        source.run(py, |resolver| {
            lock(&self.inner).pages(
                path,
                text,
                resolver,
                &paper,
                |index| picked.as_ref().is_none_or(|set| set.contains(&index)),
                |_, page| {
                    drawn.push(page);
                    Ok(())
                },
            )
        })?;
        drawn.into_iter().map(PyPage::from_drawn).collect()
    }

    fn __repr__(&self) -> String {
        let painter = lock(&self.inner);
        format!(
            "Painter(language={:?}, fix_black={})",
            painter.language, painter.fix_black
        )
    }
}

/// Returns the viewport size in CSS pixels declared by `text`, if any.
#[pyfunction]
fn size_of(text: &str) -> Option<(f64, f64)> {
    cetak_buku::size_of(text)
}

/// Library version and build information.
fn build_info(py: Python<'_>) -> PyResult<Py<PyDict>> {
    let dictionary = PyDict::new(py);
    dictionary.set_item("cetak_buku", env!("CARGO_PKG_VERSION"))?;
    dictionary.set_item("python", Python::version_str())?;
    Ok(dictionary.unbind())
}

#[pymodule]
fn _cetak_buku(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("__version__", env!("CARGO_PKG_VERSION"))?;
    module.add("__build_info__", build_info(module.py())?)?;
    module.add("MAX_SIDE", cetak_buku::MAX_SIDE)?;
    module.add_class::<PyManifestItem>()?;
    module.add_class::<PyWord>()?;
    module.add_class::<PyPage>()?;
    module.add_class::<PyOptions>()?;
    module.add_class::<PyPaper>()?;
    module.add_class::<PyBook>()?;
    module.add_class::<PyPainter>()?;
    module.add_function(wrap_pyfunction!(crate::size_of, module)?)?;
    errors::register(module)?;
    Ok(())
}
