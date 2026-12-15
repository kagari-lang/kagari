#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionEncoding {
    Utf8,
    Utf16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    pub line: usize,
    pub character: usize,
}

#[derive(Debug, Clone)]
pub struct LineIndex {
    starts: Vec<usize>,
    ends: Vec<usize>,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let mut starts = vec![0];
        let mut ends = Vec::new();
        for (offset, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                ends.push(if offset > 0 && text.as_bytes()[offset - 1] == b'\r' {
                    offset - 1
                } else {
                    offset
                });
                starts.push(offset + 1);
            }
        }
        ends.push(text.len());
        Self { starts, ends }
    }

    /// Return a zero-based line without its LF or CRLF terminator.
    pub(crate) fn line_text<'a>(&self, text: &'a str, line: usize) -> Option<&'a str> {
        text.get(*self.starts.get(line)?..*self.ends.get(line)?)
    }

    pub fn position(
        &self,
        text: &str,
        offset: usize,
        encoding: PositionEncoding,
    ) -> Option<Position> {
        if !text.is_char_boundary(offset) {
            return None;
        }
        let line = self
            .starts
            .partition_point(|start| *start <= offset)
            .checked_sub(1)?;
        if offset > self.ends[line] {
            return None;
        }
        let prefix = text.get(self.starts[line]..offset)?;
        let character = match encoding {
            PositionEncoding::Utf8 => prefix.len(),
            PositionEncoding::Utf16 => prefix.encode_utf16().count(),
        };
        Some(Position { line, character })
    }

    pub fn offset(
        &self,
        text: &str,
        position: Position,
        encoding: PositionEncoding,
    ) -> Option<usize> {
        self.encoded_offset(text, position, encoding, false)
    }

    pub(crate) fn offset_utf16_clamped(&self, text: &str, position: Position) -> Option<usize> {
        self.encoded_offset(text, position, PositionEncoding::Utf16, true)
    }

    fn encoded_offset(
        &self,
        text: &str,
        position: Position,
        encoding: PositionEncoding,
        clamp: bool,
    ) -> Option<usize> {
        let line = self.line_text(text, position.line)?;
        let start = self.starts[position.line];
        match encoding {
            PositionEncoding::Utf8 => line
                .is_char_boundary(position.character)
                .then(|| start + position.character),
            PositionEncoding::Utf16 => {
                let mut units = 0;
                for (offset, ch) in line.char_indices() {
                    if units == position.character {
                        return Some(start + offset);
                    }
                    units += ch.len_utf16();
                    if units > position.character {
                        return None;
                    }
                }
                (clamp || units == position.character).then_some(start + line.len())
            }
        }
    }
}
