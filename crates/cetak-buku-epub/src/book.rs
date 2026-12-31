//! A book in its zip.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};

use encoding_rs::SHIFT_JIS;
use zip::ZipArchive;

use crate::fonts::{ENCRYPTION, Scramble, scrambled, unscramble};
use crate::package::{CONTAINER, Package, read_package, rootfile};
use crate::path::resolve;
use crate::text::decode;

/// What the bytes from 128 on mean in a zip that says nothing else.
const CP437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
                     └┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

/// Why an EPUB could not be read.
#[derive(Debug, thiserror::Error)]
pub enum EpubError {
    #[error("cannot open {}: {error}", path.display())]
    Open {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    #[error("cannot read {name} in {}: {error}", path.display())]
    Read {
        path: PathBuf,
        name: String,
        #[source]
        error: io::Error,
    },
    #[error("{} has no {name}", path.display())]
    NotThere { path: PathBuf, name: String },
    #[error("cannot understand {name} in {}: {reason}", path.display())]
    Document {
        path: PathBuf,
        name: String,
        reason: String,
    },
}

/// An EPUB that is still zipped. Its files are read one at a time.
pub struct Book {
    path: PathBuf,
    zip: ZipArchive<BufReader<File>>,
    files: HashMap<String, usize>,
    pub package_path: String,
    pub package: Package,
    scrambled: HashMap<String, Scramble>,
}

impl Book {
    /// Opens the zip and reads its package document.
    pub fn open(path: &Path) -> Result<Self, EpubError> {
        let failed = |error| EpubError::Open {
            path: path.to_path_buf(),
            error,
        };
        let file = File::open(path).map_err(failed)?;
        let mut zip = ZipArchive::new(BufReader::new(file))
            .map_err(|error| failed(io::Error::other(error)))?;
        let mut files = HashMap::new();
        for index in 0..zip.len() {
            let entry = zip
                .by_index_raw(index)
                .map_err(|error| failed(io::Error::other(error)))?;
            if entry.is_file() {
                files.insert(decode_name(entry.name_raw()), index);
            }
        }
        let mut book = Self {
            path: path.to_path_buf(),
            zip,
            files,
            package_path: String::new(),
            package: Package::default(),
            scrambled: HashMap::new(),
        };
        let container = book.text(CONTAINER)?;
        book.package_path =
            rootfile(&container).map_err(|reason| book.broken(CONTAINER, reason))?;
        let text = book.text(&book.package_path.clone())?;
        let package = read_package(&text, &book.package_path, |name| book.has(name))
            .map_err(|reason| book.broken(&book.package_path, reason))?;
        book.package = package;
        // Without it, or if it cannot be read, nothing is scrambled.
        let encryption = book.read(ENCRYPTION)?.and_then(|data| decode(&data));
        if let Some(found) = encryption {
            book.scrambled = scrambled(&found.text);
        }
        Ok(book)
    }

    /// Whether the book has a file of that name.
    pub fn has(&self, name: &str) -> bool {
        self.files.contains_key(name)
    }

    /// The names of all files.
    pub fn names(&self) -> HashSet<String> {
        self.files.keys().cloned().collect()
    }

    /// The size and checksum of a file, which the zip knows without unpacking it.
    pub fn stamp(&mut self, name: &str) -> Option<(u64, u32)> {
        let entry = self.zip.by_index_raw(*self.files.get(name)?).ok()?;
        Some((entry.size(), entry.crc32()))
    }

    /// A file of the EPUB, or `None` if it has none of that name.
    pub fn read(&mut self, name: &str) -> Result<Option<Vec<u8>>, EpubError> {
        let Some(&index) = self.files.get(name) else {
            return Ok(None);
        };
        let mut data = Vec::new();
        self.zip
            .by_index(index)
            .map_err(io::Error::other)
            .and_then(|mut entry| entry.read_to_end(&mut data))
            .map_err(|error| EpubError::Read {
                path: self.path.clone(),
                name: name.to_owned(),
                error,
            })?;
        Ok(Some(data))
    }

    /// The file that `link` in the document `base` leads to, and its path. Fonts are not scrambled anymore.
    ///
    /// `None` is for a link that leads nowhere, and for a file that is [protected](Self::is_protected).
    pub fn follow(
        &mut self,
        base: &str,
        link: &str,
    ) -> Result<Option<(String, Vec<u8>)>, EpubError> {
        let Some(path) = resolve(base, link, |path| self.has(path)) else {
            return Ok(None);
        };
        let Some(mut data) = self.read(&path)? else {
            return Ok(None);
        };
        if let Some(&scramble) = self.scrambled.get(&path) {
            let identifier = self.package.identifier.as_deref().unwrap_or_default();
            if unscramble(&mut data, scramble, identifier).is_none() {
                return Ok(None);
            }
        }
        Ok(Some((path, data)))
    }

    /// Whether only the app of a shop can read a file.
    pub fn is_protected(&self, name: &str) -> bool {
        self.scrambled.get(name) == Some(&Scramble::Unknown)
    }

    /// A file that has to be there and be text.
    pub fn text(&mut self, name: &str) -> Result<String, EpubError> {
        let Some(data) = self.read(name)? else {
            return Err(EpubError::NotThere {
                path: self.path.clone(),
                name: name.to_owned(),
            });
        };
        match decode(&data) {
            Some(text) => Ok(text.text),
            None => Err(self.broken(name, "it is not UTF-8 or UTF-16".into())),
        }
    }

    fn broken(&self, name: &str, reason: String) -> EpubError {
        EpubError::Document {
            path: self.path.clone(),
            name: name.to_owned(),
            reason,
        }
    }
}

/// A name from a zip, which may not say what it is encoded in.
fn decode_name(bytes: &[u8]) -> String {
    if let Ok(name) = str::from_utf8(bytes) {
        return name.to_string();
    }
    if let Some(name) = SHIFT_JIS.decode_without_bom_handling_and_without_replacement(bytes) {
        return name.into_owned();
    }
    bytes
        .iter()
        .filter_map(|&byte| match byte.checked_sub(128) {
            None => Some(char::from(byte)),
            Some(high) => CP437.chars().nth(high.into()),
        })
        .collect()
}
