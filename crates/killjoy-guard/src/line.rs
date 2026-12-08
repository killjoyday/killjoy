//! Reading one newline-ended message without ever buffering more than a limit.

use std::io::{self, BufRead, Read};

#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    /// A complete line, without its newline.
    Text(Vec<u8>),
    /// More than the limit arrived before a newline. The rest is unread.
    TooLong,
    /// The other side closed the stream.
    End,
}

pub fn read_line<R: BufRead>(reader: &mut R, max: usize) -> io::Result<Line> {
    let mut line = Vec::new();
    let limit = u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1);
    reader.by_ref().take(limit).read_until(b'\n', &mut line)?;
    if line.last() == Some(&b'\n') {
        line.pop();
        Ok(Line::Text(line))
    } else if line.len() > max {
        Ok(Line::TooLong)
    } else {
        Ok(Line::End)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_split_and_bounded() {
        let mut input: &[u8] = b"one\ntwo\n";
        assert_eq!(
            read_line(&mut input, 8).unwrap(),
            Line::Text(b"one".to_vec())
        );
        assert_eq!(
            read_line(&mut input, 8).unwrap(),
            Line::Text(b"two".to_vec())
        );
        assert_eq!(read_line(&mut input, 8).unwrap(), Line::End);

        let mut long: &[u8] = b"0123456789\n";
        assert_eq!(read_line(&mut long, 8).unwrap(), Line::TooLong);
        let mut exact: &[u8] = b"01234567\n";
        assert_eq!(
            read_line(&mut exact, 9).unwrap(),
            Line::Text(b"01234567".to_vec())
        );
        // A stream that ends mid-line never yields a partial message.
        let mut partial: &[u8] = b"half";
        assert_eq!(read_line(&mut partial, 8).unwrap(), Line::End);
    }
}
