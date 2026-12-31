//! Scanner that provides an iterator over JSONC tokens.

use std::{iter::FusedIterator, ops::Range};

use crate::error::Error;

/// Event combines a JSON Token and range in the source string. It is emitted
/// from the Scanner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event<'a> {
    pub token: Token<'a>,
    pub range: Range<usize>,
}

/// Token represents a single JSON token and is emitted via an Event from the
/// Scanner. Its lifetime is tied to the lifetime of the source string.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Token<'a> {
    Newline,
    ObjectStart,
    ObjectEnd,
    ArrayStart,
    ArrayEnd,
    Comma,
    Colon,
    Null,
    LineComment(&'a str),
    BlockComment(&'a str),
    /// Raw, un-unescaped interior slice of a JSON string (excluding the
    /// surrounding `"` quotes). Escape sequences such as `\n` or `\uXXXX`
    /// are validated by the scanner but preserved verbatim.
    String(&'a str),
    Number(&'a str),
    Bool(bool),
}

/// ScanResult represents the output of the Scanner Iterator.
pub type ScanResult<'a> = Result<Event<'a>, Error>;

/// Scanner is a lexer for JSON with C-style comments and trailing commas. It is
/// itself an `Iterator` over `ScanResult`s. Usually, a Scanner is only required
/// to be used directly when you want to filter out certain Token types (like
/// with the `without_metadata` method).
pub struct Scanner<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
    has_error: bool,
}

impl<'a> Iterator for Scanner<'a> {
    type Item = ScanResult<'a>;

    fn next(&mut self) -> Option<ScanResult<'a>> {
        if self.has_error {
            return None;
        }
        match self.parse_value() {
            Some(Err(err)) => {
                self.has_error = true;
                Some(Err(err))
            }
            v => v,
        }
    }
}

impl FusedIterator for Scanner<'_> {}

impl<'a> Scanner<'a> {
    /// Creates a new Scanner from the input string.
    pub fn new(input: &'a str) -> Self {
        Scanner {
            input,
            bytes: input.as_bytes(),
            pos: 0,
            has_error: false,
        }
    }

    /// Return an `Iterator` that filters out all C-style comments and newlines.
    pub fn without_metadata(self) -> impl Iterator<Item = ScanResult<'a>> {
        self.filter(|event| {
            if let Ok(event) = event {
                match event.token {
                    Token::BlockComment(_) | Token::LineComment(_) | Token::Newline => {
                        return false;
                    }
                    _ => {}
                }
            }
            true
        })
    }

    fn parse_value(&mut self) -> Option<ScanResult<'a>> {
        self.skip_whitespace();
        let (start, b) = self.next_byte()?;
        let res = match b {
            b'\n' => Ok(Event {
                token: Token::Newline,
                range: start..(start + 1),
            }),
            b'{' => Ok(Event {
                token: Token::ObjectStart,
                range: start..(start + 1),
            }),
            b'}' => Ok(Event {
                token: Token::ObjectEnd,
                range: start..(start + 1),
            }),
            b'[' => Ok(Event {
                token: Token::ArrayStart,
                range: start..(start + 1),
            }),
            b']' => Ok(Event {
                token: Token::ArrayEnd,
                range: start..(start + 1),
            }),
            b',' => Ok(Event {
                token: Token::Comma,
                range: start..(start + 1),
            }),
            b':' => Ok(Event {
                token: Token::Colon,
                range: start..(start + 1),
            }),
            b'n' => self.parse_null(start),
            b't' => self.parse_bool_true(start),
            b'f' => self.parse_bool_false(start),
            b'/' => self.parse_comment(start),
            b'"' => self.parse_string(start),
            b'0'..=b'9' | b'-' => self.parse_number(start, b),
            _ => Err(self.unexpected_char(start)),
        };
        Some(res)
    }

    fn parse_number(&mut self, start: usize, curr: u8) -> ScanResult<'a> {
        let curr = if curr == b'-' {
            self.next_digit()?
        } else {
            curr
        };
        if curr == b'0' {
            // RFC 8259: a leading zero must not be followed by another digit.
            // Note: "-0" is valid (the '-' is consumed above) and passes here
            // because the '0' is the only digit.
            if let Some(b) = self.peek_byte() {
                if b.is_ascii_digit() {
                    return Err(Error::UnexpectedCharacter(self.pos, b as char));
                }
            }
        } else {
            self.skip_digits();
        }

        if self.peek_byte() == Some(b'.') {
            self.pos += 1;
            self.next_digit()?;
            self.skip_digits();
        }

        if matches!(self.peek_byte(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek_byte(), Some(b'-' | b'+')) {
                self.pos += 1;
            }
            self.next_digit()?;
            self.skip_digits();
        }

        let range = start..self.pos;
        Ok(Event {
            token: Token::Number(&self.input[range.clone()]),
            range,
        })
    }

    fn parse_string(&mut self, start: usize) -> ScanResult<'a> {
        while let Some((i, b)) = self.next_byte() {
            match b {
                b'\\' => match self.next_byte() {
                    Some((esc_idx, esc)) => match esc {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xDC00..=0xDFFF).contains(&code) {
                                // Lone low surrogate is invalid.
                                return Err(Error::UnexpectedCharacter(esc_idx, 'u'));
                            }
                            if (0xD800..=0xDBFF).contains(&code) {
                                // High surrogate must be immediately followed by \uXXXX
                                // where XXXX is a low surrogate (0xDC00..=0xDFFF).
                                match self.next_byte() {
                                    Some((_, b'\\')) => {}
                                    Some((j, _)) => return Err(self.unexpected_char(j)),
                                    None => return Err(Error::UnexpectedEOF),
                                }
                                let low_u_idx = match self.next_byte() {
                                    Some((j, b'u')) => j,
                                    Some((j, _)) => return Err(self.unexpected_char(j)),
                                    None => return Err(Error::UnexpectedEOF),
                                };
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(Error::UnexpectedCharacter(low_u_idx, 'u'));
                                }
                            }
                        }
                        _ => return Err(self.unexpected_char(esc_idx)),
                    },
                    None => return Err(Error::UnexpectedEOF),
                },
                b'"' => {
                    return Ok(Event {
                        token: Token::String(&self.input[(start + 1)..i]),
                        range: start..self.pos,
                    });
                }
                0x00..=0x1F => {
                    return Err(Error::UnexpectedCharacter(i, b as char));
                }
                // All other ASCII bytes (0x20..=0x7F) and all valid UTF-8
                // non-ASCII bytes (>= 0x80) are valid JSON string characters.
                _ => {}
            }
        }
        Err(Error::UnexpectedEOF)
    }

    fn parse_hex4(&mut self) -> Result<u16, Error> {
        let mut value: u16 = 0;
        for _ in 0..4 {
            match self.next_byte() {
                Some((i, b)) => {
                    let digit = match b {
                        b'0'..=b'9' => (b - b'0') as u16,
                        b'a'..=b'f' => (b - b'a' + 10) as u16,
                        b'A'..=b'F' => (b - b'A' + 10) as u16,
                        _ => return Err(self.unexpected_char(i)),
                    };
                    value = (value << 4) | digit;
                }
                None => return Err(Error::UnexpectedEOF),
            }
        }
        Ok(value)
    }

    fn parse_comment(&mut self, start: usize) -> ScanResult<'a> {
        match self.next_byte() {
            Some((_, b'/')) => self.parse_line_comment(start),
            Some((_, b'*')) => self.parse_block_comment(start),
            Some((i, _)) => Err(self.unexpected_char(i)),
            None => Err(Error::UnexpectedEOF),
        }
    }

    fn parse_line_comment(&mut self, start: usize) -> ScanResult<'a> {
        let end = loop {
            match self.peek_byte() {
                Some(b'\n') => break self.pos,
                Some(b'\r') => {
                    let cr_pos = self.pos;
                    self.pos += 1;
                    if self.peek_byte() == Some(b'\n') {
                        break cr_pos;
                    }
                }
                Some(_) => {
                    self.pos += 1;
                }
                None => break self.bytes.len(),
            }
        };
        Ok(Event {
            token: Token::LineComment(&self.input[(start + 2)..end]),
            range: start..end,
        })
    }

    fn parse_block_comment(&mut self, start: usize) -> ScanResult<'a> {
        while let Some((i, b)) = self.next_byte() {
            if b == b'*' && self.peek_byte() == Some(b'/') {
                self.pos += 1;
                return Ok(Event {
                    token: Token::BlockComment(&self.input[(start + 2)..i]),
                    range: start..self.pos,
                });
            }
        }
        Err(Error::UnexpectedEOF)
    }

    fn parse_null(&mut self, start: usize) -> ScanResult<'a> {
        self.expect_bytes(b"ull")?;
        Ok(Event {
            token: Token::Null,
            range: start..(start + 4),
        })
    }

    fn parse_bool_true(&mut self, start: usize) -> ScanResult<'a> {
        self.expect_bytes(b"rue")?;
        Ok(Event {
            token: Token::Bool(true),
            range: start..(start + 4),
        })
    }

    fn parse_bool_false(&mut self, start: usize) -> ScanResult<'a> {
        self.expect_bytes(b"alse")?;
        Ok(Event {
            token: Token::Bool(false),
            range: start..(start + 5),
        })
    }

    fn expect_bytes(&mut self, expected: &[u8]) -> Result<(), Error> {
        for &expected_byte in expected {
            match self.next_byte() {
                Some((i, b)) => {
                    if b != expected_byte {
                        return Err(self.unexpected_char(i));
                    }
                }
                None => return Err(Error::UnexpectedEOF),
            }
        }
        Ok(())
    }

    fn next_digit(&mut self) -> Result<u8, Error> {
        match self.next_byte() {
            Some((i, b)) => {
                if b.is_ascii_digit() {
                    Ok(b)
                } else {
                    Err(self.unexpected_char(i))
                }
            }
            None => Err(Error::UnexpectedEOF),
        }
    }

    fn skip_digits(&mut self) {
        while let Some(b) = self.peek_byte() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn skip_whitespace(&mut self) {
        while let Some(b) = self.peek_byte() {
            if matches!(b, b' ' | b'\t' | b'\r') {
                self.pos += 1;
            } else {
                return;
            }
        }
    }

    fn next_byte(&mut self) -> Option<(usize, u8)> {
        let b = *self.bytes.get(self.pos)?;
        let idx = self.pos;
        self.pos += 1;
        Some((idx, b))
    }

    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn unexpected_char(&self, idx: usize) -> Error {
        let b = self.bytes[idx];
        let c = if b < 0x80 {
            b as char
        } else {
            self.input[idx..]
                .chars()
                .next()
                .expect("valid UTF-8 at char boundary")
        };
        Error::UnexpectedCharacter(idx, c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scanner() {
        let input = r#"{
            // This is a comment.
            "key1": "val1",
            "key2": 100,
            /*
             * This is a block comment.
             */
            "key3":[    true,    "1", 2, {}, null,  ]
        }"#;
        let expected = vec![
            Event {
                token: Token::ObjectStart,
                range: 0..1,
            },
            Event {
                token: Token::Newline,
                range: 1..2,
            },
            Event {
                token: Token::LineComment(" This is a comment."),
                range: 14..35,
            },
            Event {
                token: Token::Newline,
                range: 35..36,
            },
            Event {
                token: Token::String("key1"),
                range: 48..54,
            },
            Event {
                token: Token::Colon,
                range: 54..55,
            },
            Event {
                token: Token::String("val1"),
                range: 56..62,
            },
            Event {
                token: Token::Comma,
                range: 62..63,
            },
            Event {
                token: Token::Newline,
                range: 63..64,
            },
            Event {
                token: Token::String("key2"),
                range: 76..82,
            },
            Event {
                token: Token::Colon,
                range: 82..83,
            },
            Event {
                token: Token::Number("100"),
                range: 84..87,
            },
            Event {
                token: Token::Comma,
                range: 87..88,
            },
            Event {
                token: Token::Newline,
                range: 88..89,
            },
            Event {
                token: Token::BlockComment(
                    "\n             * This is a block comment.\n             ",
                ),
                range: 101..159,
            },
            Event {
                token: Token::Newline,
                range: 159..160,
            },
            Event {
                token: Token::String("key3"),
                range: 172..178,
            },
            Event {
                token: Token::Colon,
                range: 178..179,
            },
            Event {
                token: Token::ArrayStart,
                range: 179..180,
            },
            Event {
                token: Token::Bool(true),
                range: 184..188,
            },
            Event {
                token: Token::Comma,
                range: 188..189,
            },
            Event {
                token: Token::String("1"),
                range: 193..196,
            },
            Event {
                token: Token::Comma,
                range: 196..197,
            },
            Event {
                token: Token::Number("2"),
                range: 198..199,
            },
            Event {
                token: Token::Comma,
                range: 199..200,
            },
            Event {
                token: Token::ObjectStart,
                range: 201..202,
            },
            Event {
                token: Token::ObjectEnd,
                range: 202..203,
            },
            Event {
                token: Token::Comma,
                range: 203..204,
            },
            Event {
                token: Token::Null,
                range: 205..209,
            },
            Event {
                token: Token::Comma,
                range: 209..210,
            },
            Event {
                token: Token::ArrayEnd,
                range: 212..213,
            },
            Event {
                token: Token::Newline,
                range: 213..214,
            },
            Event {
                token: Token::ObjectEnd,
                range: 222..223,
            },
        ];

        let scanner = Scanner::new(input);
        let output = scanner.map(|v| v.unwrap()).collect::<Vec<_>>();
        assert_eq!(output, expected);

        for event in output {
            match event.token {
                Token::Newline => assert_eq!(&input[event.range], "\n"),
                Token::ObjectStart => assert_eq!(&input[event.range], "{"),
                Token::ObjectEnd => assert_eq!(&input[event.range], "}"),
                Token::ArrayStart => assert_eq!(&input[event.range], "["),
                Token::ArrayEnd => assert_eq!(&input[event.range], "]"),
                Token::Comma => assert_eq!(&input[event.range], ","),
                Token::Colon => assert_eq!(&input[event.range], ":"),
                Token::Null => assert_eq!(&input[event.range], "null"),
                Token::LineComment(v) => assert_eq!(&input[event.range], ["//", v].join("")),
                Token::BlockComment(v) => assert_eq!(&input[event.range], ["/*", v, "*/"].join("")),
                Token::String(v) => assert_eq!(&input[event.range], ["\"", v, "\""].join("")),
                Token::Number(v) => assert_eq!(&input[event.range], v),
                Token::Bool(v) => assert_eq!(&input[event.range], if v { "true" } else { "false" }),
            }
        }
    }

    #[test]
    fn test_line_comment() {
        let input = "//";
        let exp = Event {
            token: Token::LineComment(""),
            range: 0..2,
        };
        let scanner = Scanner::new(input);
        let output = scanner.map(|v| v.unwrap()).collect::<Vec<_>>();
        assert_eq!(output, vec![exp]);
    }

    #[test]
    fn test_number() {
        let input = "0.01";
        let exp = Event {
            token: Token::Number("0.01"),
            range: 0..4,
        };
        let scanner = Scanner::new(input);
        let output = scanner.map(|v| v.unwrap()).collect::<Vec<_>>();
        assert_eq!(output, vec![exp]);
    }

    #[test]
    fn test_number_leading_zero_rejected() {
        for invalid in ["05", "00", "0123", "-05", "-00"] {
            let scanner = Scanner::new(invalid);
            let results: Vec<_> = scanner.collect();
            assert!(
                results.iter().any(|r| r.is_err()),
                "expected error for input: {invalid}"
            );
        }
    }

    #[test]
    fn test_number_leading_zero_valid() {
        for valid in ["0", "-0", "0.5", "0e10", "0E10", "0.0e1"] {
            let mut scanner = Scanner::new(valid);
            let event = scanner
                .next()
                .expect("expected an event")
                .expect("expected Ok");
            assert_eq!(event.token, Token::Number(valid));
            assert_eq!(&valid[event.range.clone()], valid);
            assert!(scanner.next().is_none(), "expected no more events");
        }
    }

    #[test]
    fn test_string_max_unicode_and_non_ascii() {
        // U+10FFFF is the maximum valid Unicode scalar value and must be accepted.
        let max_str = format!("\"{}\"", '\u{10FFFF}');
        let mut scanner = Scanner::new(&max_str);
        let event = scanner.next().unwrap().unwrap();
        assert_eq!(event.token, Token::String("\u{10FFFF}"));
        assert_eq!(event.range, 0..max_str.len());
        assert!(scanner.next().is_none());

        // Other multi-byte UTF-8 characters and DEL (0x7F).
        let input = "\"hello 🌍 日本語 \x7f\"";
        let mut scanner = Scanner::new(input);
        let event = scanner.next().unwrap().unwrap();
        assert_eq!(event.token, Token::String("hello 🌍 日本語 \x7f"));
        assert_eq!(event.range, 0..input.len());
        assert!(scanner.next().is_none());
    }

    #[test]
    fn test_string_control_characters_rejected() {
        for byte in 0x00u8..=0x1F {
            let c = byte as char;
            let input = format!("\"{c}\"");
            let mut scanner = Scanner::new(&input);
            assert_eq!(
                scanner.next(),
                Some(Err(Error::UnexpectedCharacter(1, c))),
                "expected control char 0x{byte:02X} to be rejected"
            );
        }
    }

    #[test]
    fn test_string_surrogate_pairs_valid() {
        for input in [
            r#""\uD83D\uDE00""#,
            r#""\ud83d\ude00""#,
            r#""\uD800\uDC00""#,
            r#""\uDBFF\uDFFF""#,
            r#""prefix\uD83D\uDE00suffix""#,
            r#""\u0041\uD7FF\uE000\uFFFF""#,
        ] {
            let mut scanner = Scanner::new(input);
            let event = scanner.next().unwrap().unwrap();
            assert_eq!(event.token, Token::String(&input[1..input.len() - 1]));
            assert_eq!(event.range, 0..input.len());
            assert!(scanner.next().is_none());
        }
    }

    #[test]
    fn test_string_surrogate_pairs_invalid() {
        // Lone low surrogates.
        for input in [r#""\uDC00""#, r#""\uDE00""#, r#""\uDFFF""#] {
            let mut scanner = Scanner::new(input);
            assert_eq!(
                scanner.next(),
                Some(Err(Error::UnexpectedCharacter(2, 'u'))),
                "expected lone low surrogate error for {input}"
            );
        }

        // Lone high surrogate followed by closing quote.
        let mut scanner = Scanner::new(r#""\uD83D""#);
        assert_eq!(
            scanner.next(),
            Some(Err(Error::UnexpectedCharacter(7, '"')))
        );

        // Lone high surrogate followed by non-escape char.
        let mut scanner = Scanner::new(r#""\uD83Da""#);
        assert_eq!(
            scanner.next(),
            Some(Err(Error::UnexpectedCharacter(7, 'a')))
        );

        // High surrogate followed by non-\u escape.
        let mut scanner = Scanner::new(r#""\uD83D\n""#);
        assert_eq!(
            scanner.next(),
            Some(Err(Error::UnexpectedCharacter(8, 'n')))
        );

        // High surrogate followed by non-low-surrogate \uXXXX.
        for input in [
            r#""\uD83D\u0041""#,
            r#""\uD83D\uD83D""#,
            r#""\uD83D\uE000""#,
        ] {
            let mut scanner = Scanner::new(input);
            assert_eq!(
                scanner.next(),
                Some(Err(Error::UnexpectedCharacter(8, 'u'))),
                "expected invalid second surrogate error for {input}"
            );
        }

        // High surrogate followed by EOF at various points.
        for input in [
            r#""\uD83D"#,
            r#""\uD83D\"#,
            r#""\uD83D\u"#,
            r#""\uD83D\uDE0"#,
        ] {
            let mut scanner = Scanner::new(input);
            assert_eq!(
                scanner.next(),
                Some(Err(Error::UnexpectedEOF)),
                "expected EOF for {input}"
            );
        }
    }

    #[test]
    fn test_literals_truncated_and_misspelled() {
        // Truncated literals -> UnexpectedEOF.
        for input in ["n", "nu", "nul", "t", "tr", "tru", "f", "fa", "fal", "fals"] {
            let mut scanner = Scanner::new(input);
            assert_eq!(
                scanner.next(),
                Some(Err(Error::UnexpectedEOF)),
                "expected UnexpectedEOF for {input}"
            );
        }

        // Misspelled literals -> UnexpectedCharacter at exact offending index.
        let cases = [
            ("nulx", 3, 'x'),
            ("nxll", 1, 'x'),
            ("nuxl", 2, 'x'),
            ("trux", 3, 'x'),
            ("txue", 1, 'x'),
            ("falxe", 3, 'x'),
            ("falsx", 4, 'x'),
            ("fxalse", 1, 'x'),
            ("nul€", 3, '€'),
        ];
        for (input, idx, ch) in cases {
            let mut scanner = Scanner::new(input);
            assert_eq!(
                scanner.next(),
                Some(Err(Error::UnexpectedCharacter(idx, ch))),
                "unexpected error for {input}"
            );
        }
    }

    #[test]
    fn test_whitespace_rfc_8259() {
        // RFC 8259 whitespace: space, tab, CR (LF emits Token::Newline).
        let input = " \t\rnull \t\r\n";
        let events: Vec<_> = Scanner::new(input).map(|r| r.unwrap()).collect();
        assert_eq!(
            events,
            vec![
                Event {
                    token: Token::Null,
                    range: 3..7,
                },
                Event {
                    token: Token::Newline,
                    range: 10..11,
                },
            ]
        );

        // Non-RFC whitespace must be rejected as UnexpectedCharacter.
        for ws in ['\u{00A0}', '\u{000B}', '\u{000C}', '\u{2000}', '\u{FEFF}'] {
            let input = format!("{ws}null");
            let mut scanner = Scanner::new(&input);
            assert_eq!(
                scanner.next(),
                Some(Err(Error::UnexpectedCharacter(0, ws))),
                "expected non-RFC whitespace U+{:04X} to be rejected",
                ws as u32
            );
        }
    }

    #[test]
    fn test_block_comments() {
        // Empty block comment.
        let mut scanner = Scanner::new("/**/");
        assert_eq!(
            scanner.next(),
            Some(Ok(Event {
                token: Token::BlockComment(""),
                range: 0..4,
            }))
        );
        assert!(scanner.next().is_none());

        // Block comment with extra asterisk.
        let mut scanner = Scanner::new("/***/");
        assert_eq!(
            scanner.next(),
            Some(Ok(Event {
                token: Token::BlockComment("*"),
                range: 0..5,
            }))
        );
        assert!(scanner.next().is_none());

        // Block comment with non-ASCII UTF-8.
        let input = "/* café 🚀 */";
        let mut scanner = Scanner::new(input);
        assert_eq!(
            scanner.next(),
            Some(Ok(Event {
                token: Token::BlockComment(" café 🚀 "),
                range: 0..input.len(),
            }))
        );
        assert!(scanner.next().is_none());

        // Unterminated block comments.
        for input in ["/*", "/*/", "/* *", "/* unclosed"] {
            let mut scanner = Scanner::new(input);
            assert_eq!(
                scanner.next(),
                Some(Err(Error::UnexpectedEOF)),
                "expected UnexpectedEOF for {input}"
            );
        }
    }

    #[test]
    fn test_crlf_line_comments() {
        let input = "// foo\r\nnull";
        let events: Vec<_> = Scanner::new(input).map(|r| r.unwrap()).collect();
        assert_eq!(
            events,
            vec![
                Event {
                    token: Token::LineComment(" foo"),
                    range: 0..6,
                },
                Event {
                    token: Token::Newline,
                    range: 7..8,
                },
                Event {
                    token: Token::Null,
                    range: 8..12,
                },
            ]
        );

        // Bare CR inside a line comment is kept as part of the comment.
        let input = "// foo\rbar\n";
        let events: Vec<_> = Scanner::new(input).map(|r| r.unwrap()).collect();
        assert_eq!(
            events,
            vec![
                Event {
                    token: Token::LineComment(" foo\rbar"),
                    range: 0..10,
                },
                Event {
                    token: Token::Newline,
                    range: 10..11,
                },
            ]
        );
    }

    #[test]
    fn test_fused_iterator() {
        fn assert_fused<I: FusedIterator>(_: &I) {}
        fn assert_eq_trait<T: Eq>() {}
        assert_eq_trait::<Event<'_>>();
        assert_eq_trait::<Token<'_>>();

        // After normal completion (None).
        let mut scanner = Scanner::new("null");
        assert_fused(&scanner);
        assert!(matches!(scanner.next(), Some(Ok(_))));
        assert_eq!(scanner.next(), None);
        assert_eq!(scanner.next(), None);
        assert_eq!(scanner.next(), None);

        // After Err.
        let mut scanner = Scanner::new("nulx true");
        assert_eq!(
            scanner.next(),
            Some(Err(Error::UnexpectedCharacter(3, 'x')))
        );
        assert_eq!(scanner.next(), None);
        assert_eq!(scanner.next(), None);
        assert_eq!(scanner.next(), None);
    }

    #[test]
    fn test_numbers_valid_and_invalid() {
        for valid in ["-0", "1e-5", "1E+5", "0.0", "-123.456e+78", "0e0"] {
            let mut scanner = Scanner::new(valid);
            let event = scanner
                .next()
                .expect("expected an event")
                .expect("expected Ok");
            assert_eq!(event.token, Token::Number(valid));
            assert_eq!(event.range, 0..valid.len());
            assert!(scanner.next().is_none());
        }

        // EOF errors.
        for invalid in ["1.", "1e", "1e+", "1e-", "-"] {
            let mut scanner = Scanner::new(invalid);
            assert_eq!(
                scanner.next(),
                Some(Err(Error::UnexpectedEOF)),
                "expected UnexpectedEOF for {invalid}"
            );
        }

        // Unexpected character errors.
        let cases = [
            ("01", 1, '1'),
            ("1.a", 2, 'a'),
            ("1.é", 2, 'é'),
            ("1e+a", 3, 'a'),
            ("-a", 1, 'a'),
        ];
        for (invalid, idx, ch) in cases {
            let mut scanner = Scanner::new(invalid);
            assert_eq!(
                scanner.next(),
                Some(Err(Error::UnexpectedCharacter(idx, ch))),
                "unexpected error for {invalid}"
            );
        }
    }
}
