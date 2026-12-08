//! Positions: language servers count columns in UTF-16 code units, the Raven editor in bytes of the UTF-8 line.

/// The byte offset in `line` of a UTF-16 column (clamped to the line).
pub fn utf16_to_byte(line: &str, col: u32) -> usize {
    let mut units = 0u32;
    for (i, c) in line.char_indices() {
        if units >= col {
            return i;
        }
        units += c.len_utf16() as u32;
        if units > col {
            // inside a surrogate pair: the start of the character
            return i;
        }
    }
    line.len()
}

/// The UTF-16 column of a byte offset in `line` (an offset inside a character counts as its start).
pub fn byte_to_utf16(line: &str, byte: usize) -> u32 {
    let mut units = 0u32;
    for (i, c) in line.char_indices() {
        if i >= byte {
            break;
        }
        units += c.len_utf16() as u32;
    }
    units
}

/// The byte offset where each line starts ('\n' ends a line).
pub fn line_starts(text: &str) -> Vec<usize> {
    let mut v = vec![0];
    v.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    v
}

fn line_at<'a>(text: &'a str, starts: &[usize], line: usize) -> &'a str {
    let s = starts[line];
    let e = starts.get(line + 1).map(|e| e - 1).unwrap_or(text.len());
    &text[s..e]
}

/// The byte offset in `text` of an LSP position (clamped: a line past the end is the end of the text).
pub fn offset(text: &str, starts: &[usize], line: u32, character: u32) -> usize {
    let l = line as usize;
    if l >= starts.len() {
        return text.len();
    }
    let content = line_at(text, starts, l);
    // a CR before the LF is not part of the line for the server
    let content = content.strip_suffix('\r').unwrap_or(content);
    starts[l] + utf16_to_byte(content, character)
}

/// The LSP position of a byte offset of `text`.
#[allow(dead_code)]
pub fn position(text: &str, starts: &[usize], off: usize) -> (u32, u32) {
    let off = off.min(text.len());
    let l = match starts.binary_search(&off) {
        Ok(i) => i,
        Err(i) => i - 1,
    };
    let content = line_at(text, starts, l);
    (l as u32, byte_to_utf16(content, off - starts[l]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_columns() {
        let line = "aé😀b"; // a(1) é(2 bytes,1 unit) 😀(4 bytes, 2 units) b
        assert_eq!(utf16_to_byte(line, 0), 0);
        assert_eq!(utf16_to_byte(line, 1), 1);
        assert_eq!(utf16_to_byte(line, 2), 3);
        assert_eq!(utf16_to_byte(line, 3), 3); // middle of the surrogate pair
        assert_eq!(utf16_to_byte(line, 4), 7);
        assert_eq!(utf16_to_byte(line, 5), 8);
        assert_eq!(utf16_to_byte(line, 99), 8);
        assert_eq!(byte_to_utf16(line, 0), 0);
        assert_eq!(byte_to_utf16(line, 3), 2);
        assert_eq!(byte_to_utf16(line, 7), 4);
        assert_eq!(byte_to_utf16(line, 8), 5);
        assert_eq!(byte_to_utf16(line, 2), 2); // inside é: after it
    }

    #[test]
    fn offsets_and_positions() {
        let text = "fn main() {\n    let s = \"😀\";\r\n}\n";
        let st = line_starts(text);
        assert_eq!(st, vec![0, 12, 33, 35]);
        assert_eq!(offset(text, &st, 1, 13), 12 + 13);
        assert_eq!(&text[offset(text, &st, 1, 15)..offset(text, &st, 1, 16)], "\"");
        assert_eq!(offset(text, &st, 1, 99), 12 + 19); // the end of the line, before the CR
        assert_eq!(offset(text, &st, 9, 0), text.len());
        assert_eq!(position(text, &st, 0), (0, 0));
        assert_eq!(position(text, &st, 12 + 19), (1, 17));
        assert_eq!(position(text, &st, 33), (2, 0));
        assert_eq!(position(text, &st, text.len()), (3, 0));
        for off in [0, 5, 12, 25, 30, 33] {
            let (l, c) = position(text, &st, off);
            assert_eq!(offset(text, &st, l, c), off);
        }
    }
}
