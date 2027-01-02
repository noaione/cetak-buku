"""Enumerations used by cetak-buku."""

from __future__ import annotations

from enum import StrEnum

__all__ = ["PageLayout"]


class PageLayout(StrEnum):
    """How a page in an EPUB spine is laid out."""

    REFLOWABLE = "reflowable"
    FIXED = "fixed"
    ROLL = "roll"
