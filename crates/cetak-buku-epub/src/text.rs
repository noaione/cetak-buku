//! The encodings of text files, to read them and to write them back.

#[derive(Debug, Clone, Copy)]
enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

/// A text file, and what it takes to write it back.
pub struct Text {
    /// Without the byte order mark.
    pub text: String,
    encoding: Encoding,
    mark: bool,
}

/// UTF-8 or UTF-16, which are what EPUB allows.
pub fn decode(data: &[u8]) -> Option<Text> {
    let (encoding, mark, rest) = match data {
        [0xef, 0xbb, 0xbf, rest @ ..] => (Encoding::Utf8, true, rest),
        [0xff, 0xfe, rest @ ..] => (Encoding::Utf16Le, true, rest),
        [0xfe, 0xff, rest @ ..] => (Encoding::Utf16Be, true, rest),
        [b'<', 0, ..] => (Encoding::Utf16Le, false, data),
        [0, b'<', ..] => (Encoding::Utf16Be, false, data),
        _ => (Encoding::Utf8, false, data),
    };
    let text = match encoding {
        Encoding::Utf8 => String::from_utf8(rest.to_vec()).ok()?,
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let (pairs, odd) = rest.as_chunks::<2>();
            let units = pairs.iter().map(|&pair| match encoding {
                Encoding::Utf16Be => u16::from_be_bytes(pair),
                _ => u16::from_le_bytes(pair),
            });
            char::decode_utf16(units)
                .collect::<Result<String, _>>()
                .ok()
                .filter(|_| odd.is_empty())?
        }
    };
    Some(Text {
        text,
        encoding,
        mark,
    })
}

impl Text {
    /// `text` as bytes of the same kind as the file was.
    pub fn encode(&self, text: &str) -> Vec<u8> {
        let text = match self.mark {
            true => format!("\u{feff}{text}"),
            false => text.to_owned(),
        };
        match self.encoding {
            Encoding::Utf8 => text.into_bytes(),
            Encoding::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            Encoding::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_written_back_as_it_was() {
        let text = "\u{feff}<a>表</a>\r\n";
        let le: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for data in [text.as_bytes(), &le, &be, &le[2..], &be[2..], b"<a/>"] {
            let found = decode(data).unwrap();
            assert_eq!(found.encode(&found.text), data);
        }
        assert!(decode(b"\xff\xfe<").is_none());
        assert!(decode(b"<a>\x93</a>").is_none());
    }
}
