//! Error handling for the fjson crate.

use std::{
    error,
    fmt::{self, Display},
    ops::Range,
};

use crate::scanner::{Event, Token};

/// The error type used in this crate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The maximum allowed recursion was exceeded.
    RecursionLimitExceeded,
    /// An unexpected character was encountered when tokenizing the JSON source.
    UnexpectedCharacter(usize, char),
    /// An unexpected JSON token was encountered when parsing the source.
    UnexpectedToken(Range<usize>, TokenType),
    /// The end-of-file was reached while parsing the JSON source.
    UnexpectedEOF,
    /// Error formatting the JSON to the std::fmt::Writer provided.
    Write(fmt::Error),
}

impl Error {
    /// Returns the byte span in the input associated with this error, if any.
    ///
    /// Returns `Some(i..i + c.len_utf8())` for [`Error::UnexpectedCharacter`],
    /// `Some(range.clone())` for [`Error::UnexpectedToken`], and `None` for
    /// errors without a source position.
    pub fn span(&self) -> Option<Range<usize>> {
        match self {
            Self::UnexpectedCharacter(i, c) => Some(*i..*i + c.len_utf8()),
            Self::UnexpectedToken(range, _) => Some(range.clone()),
            Self::RecursionLimitExceeded | Self::UnexpectedEOF | Self::Write(_) => None,
        }
    }

    /// Returns the 1-based `(line, column)` position of this error within
    /// `input`, if this error has a valid byte offset in `input`.
    ///
    /// `line` is 1-based (counting `\n` line breaks, supporting both LF and
    /// CRLF) and `column` is 1-based in Unicode scalar values (`char`s) on that
    /// line. An offset equal to `input.len()` is accepted and returns the
    /// past-the-end `(line, column)` position.
    ///
    /// Returns `None` for [`Error::RecursionLimitExceeded`],
    /// [`Error::UnexpectedEOF`], [`Error::Write`], or if the error's byte index
    /// is out of bounds or not on a UTF-8 character boundary of `input`.
    pub fn line_col(&self, input: &str) -> Option<(usize, usize)> {
        let idx = match self {
            Self::UnexpectedCharacter(idx, _) => *idx,
            Self::UnexpectedToken(range, _) => range.start,
            Self::RecursionLimitExceeded | Self::UnexpectedEOF | Self::Write(_) => return None,
        };
        let prefix = input.get(..idx)?;
        let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
        let line_start = prefix.rfind('\n').map_or(0, |pos| pos + 1);
        let col = prefix[line_start..].chars().count() + 1;
        Some((line, col))
    }
}

impl error::Error for Error {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        if let Error::Write(err) = self {
            Some(err)
        } else {
            None
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RecursionLimitExceeded => write!(f, "maximum recursion limit exceeded"),
            Self::UnexpectedCharacter(i, c) => {
                write!(f, "unexpected character at index {i}: '{c}'")
            }
            Self::UnexpectedToken(range, typ) => {
                write!(
                    f,
                    "unexpected token at index range {} -> {}: '{}'",
                    range.start, range.end, typ
                )
            }
            Self::UnexpectedEOF => f.write_str("unexpected end of file"),
            Self::Write(err) => write!(f, "writing: {err}"),
        }
    }
}

impl From<fmt::Error> for Error {
    fn from(value: fmt::Error) -> Self {
        Error::Write(value)
    }
}

impl std::convert::From<Event<'_>> for Error {
    fn from(value: Event<'_>) -> Self {
        Error::UnexpectedToken(value.range, TokenType::from(value.token))
    }
}

impl std::convert::From<&Event<'_>> for Error {
    fn from(value: &Event<'_>) -> Self {
        Error::UnexpectedToken(value.range.clone(), TokenType::from(value.token))
    }
}

/// The different types of JSON tokens.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TokenType {
    Newline,
    ObjectStart,
    ObjectEnd,
    ArrayStart,
    ArrayEnd,
    Comma,
    Colon,
    Null,
    LineComment,
    BlockComment,
    String,
    Number,
    Bool,
}

impl std::convert::From<Token<'_>> for TokenType {
    fn from(value: Token<'_>) -> Self {
        match value {
            Token::Newline => TokenType::Newline,
            Token::ObjectStart => TokenType::ObjectStart,
            Token::ObjectEnd => TokenType::ObjectEnd,
            Token::ArrayStart => TokenType::ArrayStart,
            Token::ArrayEnd => TokenType::ArrayEnd,
            Token::Comma => TokenType::Comma,
            Token::Colon => TokenType::Colon,
            Token::Null => TokenType::Null,
            Token::LineComment(_) => TokenType::LineComment,
            Token::BlockComment(_) => TokenType::BlockComment,
            Token::String(_) => TokenType::String,
            Token::Number(_) => TokenType::Number,
            Token::Bool(_) => TokenType::Bool,
        }
    }
}

impl Display for TokenType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let out = match self {
            TokenType::Newline => "\\n",
            TokenType::ObjectStart => "{",
            TokenType::ObjectEnd => "}",
            TokenType::ArrayStart => "[",
            TokenType::ArrayEnd => "]",
            TokenType::Comma => ",",
            TokenType::Colon => ":",
            TokenType::Null => "null",
            TokenType::LineComment => "line comment",
            TokenType::BlockComment => "block comment",
            TokenType::String => "string",
            TokenType::Number => "number",
            TokenType::Bool => "bool",
        };
        f.write_str(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_span() {
        assert_eq!(Error::UnexpectedCharacter(4, 'x').span(), Some(4..5));
        assert_eq!(Error::UnexpectedCharacter(4, 'é').span(), Some(4..6));
        assert_eq!(Error::UnexpectedCharacter(4, '🦀').span(), Some(4..8));
        assert_eq!(
            Error::UnexpectedToken(10..15, TokenType::String).span(),
            Some(10..15)
        );
        assert_eq!(Error::RecursionLimitExceeded.span(), None);
        assert_eq!(Error::UnexpectedEOF.span(), None);
        assert_eq!(Error::Write(fmt::Error).span(), None);
    }

    #[test]
    fn test_line_col_single_line() {
        let input = r#"{"a": @}"#;
        let err = Error::UnexpectedCharacter(6, '@');
        assert_eq!(err.line_col(input), Some((1, 7)));

        let err = Error::UnexpectedToken(0..1, TokenType::ObjectStart);
        assert_eq!(err.line_col(input), Some((1, 1)));
    }

    #[test]
    fn test_line_col_multiline_lf() {
        let input = "{\n  \"a\": 1,\n  \"b\": ]\n}";
        let idx = input.find(']').unwrap();
        let err = Error::UnexpectedToken(idx..idx + 1, TokenType::ArrayEnd);
        assert_eq!(err.line_col(input), Some((3, 8)));
    }

    #[test]
    fn test_line_col_crlf() {
        let input = "{\r\n  \"a\": 1,\r\n  \"b\": ]\r\n}";
        let idx = input.find(']').unwrap();
        let err = Error::UnexpectedToken(idx..idx + 1, TokenType::ArrayEnd);
        assert_eq!(err.line_col(input), Some((3, 8)));
    }

    #[test]
    fn test_line_col_multibyte_utf8() {
        let input = "// héllo 🦀\n{\"café\": @}";
        let idx = input.find('@').unwrap();
        let err = Error::UnexpectedCharacter(idx, '@');
        // Line 2 is `{"café": @}` -> 1:{, 2:", 3:c, 4:a, 5:f, 6:é, 7:", 8::, 9: , 10:@
        assert_eq!(err.line_col(input), Some((2, 10)));
        assert_eq!(err.span(), Some(idx..idx + 1));

        // Multi-byte unexpected character itself
        let input_mb = "[\"🦀\", é]";
        let idx_mb = input_mb.find('é').unwrap();
        let err_mb = Error::UnexpectedCharacter(idx_mb, 'é');
        // 1:[, 2:", 3:🦀, 4:", 5:,, 6: , 7:é
        assert_eq!(err_mb.line_col(input_mb), Some((1, 7)));
        assert_eq!(err_mb.span(), Some(idx_mb..idx_mb + 'é'.len_utf8()));
    }

    #[test]
    fn test_line_col_non_positioned_and_invalid_offsets() {
        let input = "é";
        assert_eq!(Error::RecursionLimitExceeded.line_col(input), None);
        assert_eq!(Error::UnexpectedEOF.line_col(input), None);
        assert_eq!(Error::Write(fmt::Error).line_col(input), None);

        // Out of bounds
        assert_eq!(Error::UnexpectedCharacter(10, 'a').line_col(input), None);
        assert_eq!(
            Error::UnexpectedToken(10..12, TokenType::Number).line_col(input),
            None
        );

        // Mid-character (non-char-boundary) offset inside 2-byte 'é'
        assert_eq!(Error::UnexpectedCharacter(1, 'a').line_col(input), None);
        assert_eq!(
            Error::UnexpectedToken(1..2, TokenType::String).line_col(input),
            None
        );
    }

    #[test]
    fn test_line_col_eof_offset_and_bare_cr() {
        // offset == input.len() returns the past-the-end (line, col)
        assert_eq!(
            Error::UnexpectedCharacter(0, 'x').line_col(""),
            Some((1, 1))
        );
        let input = "abc\ndef";
        assert_eq!(
            Error::UnexpectedToken(input.len()..input.len(), TokenType::String).line_col(input),
            Some((2, 4))
        );
        let trailing_nl = "abc\n";
        assert_eq!(
            Error::UnexpectedCharacter(trailing_nl.len(), 'x').line_col(trailing_nl),
            Some((2, 1))
        );

        // Bare '\r' (without '\n') does not start a new line
        let bare_cr = "a\rb";
        assert_eq!(
            Error::UnexpectedCharacter(2, 'b').line_col(bare_cr),
            Some((1, 3))
        );
    }
}
