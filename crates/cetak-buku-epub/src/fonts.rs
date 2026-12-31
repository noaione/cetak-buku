//! Fonts that are scrambled, so that they only work in their book.

use std::collections::HashMap;

use sha1::{Digest, Sha1};

use crate::path::resolve;
use crate::xml::{Node, get, scan};

/// The file that says what is scrambled.
pub const ENCRYPTION: &str = "META-INF/encryption.xml";

/// How the start of a font is scrambled, so that nobody can copy it out of the book as it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scramble {
    /// The one of the specification.
    Idpf,
    /// The older one of Adobe.
    Adobe,
    /// Not a font that is scrambled, but something that is encrypted.
    Unknown,
}

/// Which files `encryption.xml` says are scrambled or encrypted, and how.
pub fn scrambled(encryption: &str) -> HashMap<String, Scramble> {
    let mut all = HashMap::new();
    let mut kind = Scramble::Unknown;
    // What was found before a mistake still counts.
    let _ = scan(encryption, |_, node| {
        let Node::Element {
            name, attributes, ..
        } = node
        else {
            return;
        };
        if name == "EncryptionMethod" {
            kind = match get(attributes, "Algorithm").as_deref() {
                Some("http://www.idpf.org/2008/embedding") => Scramble::Idpf,
                Some("http://ns.adobe.com/pdf/enc#RC") => Scramble::Adobe,
                _ => Scramble::Unknown,
            };
        } else if name == "CipherReference"
            && let Some(link) = get(attributes, "URI")
            && let Some(path) = resolve("", &link, |_| true)
        {
            all.insert(path, kind);
        }
    });
    all
}

/// Undoes what [`Scramble`] says. Doing it twice would scramble it again.
pub fn unscramble(data: &mut [u8], scramble: Scramble, identifier: &str) -> Option<()> {
    let (key, length) = match scramble {
        Scramble::Idpf => {
            let plain: String = identifier
                .chars()
                .filter(|letter| !matches!(letter, ' ' | '\t' | '\r' | '\n'))
                .collect();
            (Sha1::digest(plain.as_bytes()).to_vec(), 1040)
        }
        Scramble::Adobe => {
            let digits: Vec<u8> = identifier
                .trim_start_matches("urn:uuid:")
                .chars()
                .filter_map(|digit| Some(digit.to_digit(16)? as u8))
                .collect();
            let (pairs, _) = digits.as_chunks::<2>();
            let key: Vec<u8> = pairs.iter().map(|[high, low]| high << 4 | low).collect();
            if key.len() != 16 {
                return None;
            }
            (key, 1024)
        }
        Scramble::Unknown => return None,
    };
    for (byte, key) in data.iter_mut().take(length).zip(key.iter().cycle()) {
        *byte ^= key;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_font_is_scrambled_twice_to_get_it_back() {
        let plain: Vec<u8> = (0..2000).map(|at| (at % 251) as u8).collect();
        for (kind, identifier, length) in [
            (Scramble::Idpf, "urn:uuid:12345678 \n-1234", 1040),
            (
                Scramble::Adobe,
                "urn:uuid:12345678-1234-1234-1234-123456789ABC",
                1024,
            ),
        ] {
            let mut data = plain.clone();
            unscramble(&mut data, kind, identifier).unwrap();
            assert_ne!(data[..20], plain[..20]);
            assert_eq!(data[length..], plain[length..]);
            unscramble(&mut data, kind, identifier).unwrap();
            assert_eq!(data, plain);
        }
        // The first byte is XORed with that of the SHA-1 of `abc`.
        let mut data = [0; 2];
        unscramble(&mut data, Scramble::Idpf, " a\tbc").unwrap();
        assert_eq!(data, [0xA9, 0x99]);
        assert!(unscramble(&mut data, Scramble::Adobe, "abc").is_none());
        assert!(unscramble(&mut data, Scramble::Unknown, "abc").is_none());
    }
}
