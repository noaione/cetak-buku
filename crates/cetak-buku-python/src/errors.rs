//! Python exception types raised by cetak-buku.

use pyo3::create_exception;
use pyo3::exceptions::PyException;
use pyo3::prelude::*;

create_exception!(
    cetak_buku,
    CetakBukuError,
    PyException,
    "Base class for every failure raised by cetak-buku."
);
create_exception!(
    cetak_buku,
    EpubError,
    CetakBukuError,
    "Raised when an EPUB container or package document cannot be read."
);
create_exception!(
    cetak_buku,
    PaintError,
    CetakBukuError,
    "Base class for every rendering failure raised by cetak-buku."
);
create_exception!(
    cetak_buku,
    NotWellFormedError,
    PaintError,
    "Raised when a page document is not valid XML."
);
create_exception!(
    cetak_buku,
    UnsupportedError,
    PaintError,
    "Raised when a page uses a feature that cetak-buku does not support."
);
create_exception!(
    cetak_buku,
    FontError,
    PaintError,
    "Raised when a font is missing or cannot be loaded."
);
create_exception!(
    cetak_buku,
    SizeError,
    PaintError,
    "Raised when a page has no size or exceeds the maximum dimensions."
);
create_exception!(
    cetak_buku,
    ImageError,
    PaintError,
    "Raised when an image cannot be decoded or resized."
);
create_exception!(
    cetak_buku,
    SvgError,
    PaintError,
    "Raised when an SVG cannot be drawn."
);
create_exception!(
    cetak_buku,
    MathError,
    PaintError,
    "Raised when a MathML formula cannot be drawn."
);

/// Converts a `cetak-buku` paint error into the matching Python exception.
pub(crate) fn paint(py: Python<'_>, error: cetak_buku::PaintError) -> PyErr {
    let message = error.to_string();
    match error {
        cetak_buku::PaintError::NotWellFormed(_) => PyErr::new::<NotWellFormedError, _>(message),
        cetak_buku::PaintError::Unsupported { what, element } => {
            let err = PyErr::new::<UnsupportedError, _>(message);
            let value = err.value(py);
            let _ = value.setattr("what", what);
            let _ = value.setattr("element", element);
            err
        }
        cetak_buku::PaintError::Font(_) => PyErr::new::<FontError, _>(message),
        cetak_buku::PaintError::NoSize | cetak_buku::PaintError::Size(_) => {
            PyErr::new::<SizeError, _>(message)
        }
        cetak_buku::PaintError::Image { path, error } => {
            let err = PyErr::new::<ImageError, _>(message);
            let value = err.value(py);
            let _ = value.setattr("path", path);
            let _ = value.setattr("reason", error);
            err
        }
        cetak_buku::PaintError::Svg(_) => PyErr::new::<SvgError, _>(message),
        cetak_buku::PaintError::Math(_) => PyErr::new::<MathError, _>(message),
        cetak_buku::PaintError::Text(_)
        | cetak_buku::PaintError::File(_)
        | cetak_buku::PaintError::Edit(_) => PyErr::new::<PaintError, _>(message),
    }
}

/// Converts a `cetak-buku-epub` error into a Python exception.
pub(crate) fn epub(error: cetak_buku_epub::EpubError) -> PyErr {
    PyErr::new::<EpubError, _>(error.to_string())
}

/// Registers all exception types on the native module.
pub(crate) fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = module.py();
    module.add("CetakBukuError", py.get_type::<CetakBukuError>())?;
    module.add("EpubError", py.get_type::<EpubError>())?;
    module.add("PaintError", py.get_type::<PaintError>())?;
    module.add("NotWellFormedError", py.get_type::<NotWellFormedError>())?;
    module.add("UnsupportedError", py.get_type::<UnsupportedError>())?;
    module.add("FontError", py.get_type::<FontError>())?;
    module.add("SizeError", py.get_type::<SizeError>())?;
    module.add("ImageError", py.get_type::<ImageError>())?;
    module.add("SvgError", py.get_type::<SvgError>())?;
    module.add("MathError", py.get_type::<MathError>())?;
    Ok(())
}
