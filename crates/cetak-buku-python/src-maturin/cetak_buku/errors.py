"""Exceptions raised by cetak-buku."""

from __future__ import annotations

from cetak_buku._cetak_buku import (
    CetakBukuError,
    EpubError,
    FontError,
    ImageError,
    MathError,
    NotWellFormedError,
    PaintError,
    SizeError,
    SvgError,
    UnsupportedError,
)

__all__ = [
    "CetakBukuError",
    "EpubError",
    "FontError",
    "ImageError",
    "MathError",
    "NotWellFormedError",
    "PaintError",
    "SizeError",
    "SvgError",
    "UnsupportedError",
]
