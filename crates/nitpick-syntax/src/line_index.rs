/// Byte-offset to line/column lookup that scans the source once.
///
/// The analyzers ask for the line of every declaration and statement. Counting
/// newlines from the start of the file each time made large files quadratic.
#[derive(Debug, Clone)]
pub struct LineIndex<'a> {
    source: &'a str,
    /// Byte offset at which each line starts. Always holds at least `0`.
    line_starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    pub fn new(source: &'a str) -> Self {
        let mut line_starts = vec![0];
        line_starts.extend(
            source
                .bytes()
                .enumerate()
                .filter(|(_, b)| *b == b'\n')
                .map(|(i, _)| i + 1),
        );
        Self {
            source,
            line_starts,
        }
    }

    fn clamp(&self, byte_offset: usize) -> usize {
        let mut offset = byte_offset.min(self.source.len());
        while !self.source.is_char_boundary(offset) {
            offset -= 1;
        }
        offset
    }

    fn line_slot(&self, offset: usize) -> usize {
        self.line_starts
            .partition_point(|start| *start <= offset)
            .saturating_sub(1)
    }

    /// One-based line holding `byte_offset`. Offsets past the end map to the last line.
    pub fn line(&self, byte_offset: usize) -> u32 {
        let slot = self.line_slot(self.clamp(byte_offset));
        u32::try_from(slot + 1).unwrap_or(u32::MAX)
    }

    /// One-based line and one-based UTF-16 column, the form the workbench uses.
    pub fn line_col(&self, byte_offset: usize) -> (u32, u32) {
        let (line, col) = self.position_utf16(byte_offset);
        (line.saturating_add(1), col.saturating_add(1))
    }

    /// Zero-based line and zero-based UTF-16 column, the form LSP uses.
    pub fn position_utf16(&self, byte_offset: usize) -> (u32, u32) {
        let offset = self.clamp(byte_offset);
        let slot = self.line_slot(offset);
        let start = self.line_starts.get(slot).copied().unwrap_or(0);
        let col = self.source[start..offset].encode_utf16().count();
        (
            u32::try_from(slot).unwrap_or(u32::MAX),
            u32::try_from(col).unwrap_or(u32::MAX),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::LineIndex;

    #[test]
    fn maps_offsets_like_a_fresh_scan() {
        let src = "a\r\n🌍b\n\nlast";
        let index = LineIndex::new(src);
        for offset in 0..=src.len() + 3 {
            let capped = {
                let mut o = offset.min(src.len());
                while !src.is_char_boundary(o) {
                    o -= 1;
                }
                o
            };
            let line = src[..capped].bytes().filter(|b| *b == b'\n').count();
            let col = src[..capped]
                .rsplit('\n')
                .next()
                .unwrap_or_default()
                .encode_utf16()
                .count();
            assert_eq!(
                index.position_utf16(offset),
                (line as u32, col as u32),
                "offset {offset}"
            );
            assert_eq!(index.line(offset), line as u32 + 1);
        }
        assert_eq!(index.line_col(3), (2, 1));
        assert_eq!(LineIndex::new("").line_col(9), (1, 1));
    }
}
