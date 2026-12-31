//! Parse JSONC into an abstract syntax tree.

use std::iter::Peekable;

use crate::error::Error;
use crate::scanner::{Event, ScanResult, Scanner, Token};

/// Root represents the root JSON value. It may include `Metadata` above and
/// below the actual value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root<'a> {
    pub meta_above: Vec<Metadata<'a>>,
    pub value: Value<'a>,
    pub meta_below: Vec<Metadata<'a>>,
}

/// Value represents a JSON value. The `comments` field includes any comments
/// located on the same line as the value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Value<'a> {
    pub token: ValueToken<'a>,
    pub comments: Vec<Comment<'a>>,
}

/// ValueToken represents the JSON "token" of a `Value`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValueToken<'a> {
    Object(Vec<ObjectValue<'a>>),
    Array(Vec<ArrayValue<'a>>),
    /// The raw, un-unescaped interior slice of a JSON string (without the
    /// surrounding `"` quotes). Escape sequences are preserved verbatim as they
    /// appear in the input.
    String(&'a str),
    Number(&'a str),
    Bool(bool),
    Null,
}

/// ArrayValue represents the possible values inside of a JSON array.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArrayValue<'a> {
    Metadata(Metadata<'a>),
    ArrayVal(Value<'a>),
}

/// ObjectValue represents the possible values inside of a JSON object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObjectValue<'a> {
    Metadata(Metadata<'a>),
    KeyVal(&'a str, Value<'a>),
}

/// Metadata represents non-JSON values such as `Comment`s and `Newline`s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Metadata<'a> {
    Comment(Comment<'a>),
    Newline,
}

/// Comment represents a C-style comment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Comment<'a> {
    Line(&'a str),
    Block(&'a str),
}

const RECURSION_LIMIT: u8 = 128;

/// Parse the provided JSON string into a `Root` object.
pub fn parse(input: &str) -> Result<Root<'_>, Error> {
    parse_iter(Scanner::new(input))
}

/// Parse the provided `Iterator` of `ScanResult`s into a `Root` object. The
/// iterator should be created via a `Scanner` instance.
pub fn parse_iter<'a, I>(iter: I) -> Result<Root<'a>, Error>
where
    I: Iterator<Item = ScanResult<'a>>,
{
    let mut s = iter.peekable();
    skip_newlines(&mut s)?;
    let mut meta_above = Vec::new();
    while let Some(meta) = parse_metadata(&mut s)? {
        meta_above.push(meta);
    }
    let typ = parse_next_value(&mut s, RECURSION_LIMIT)?;
    let comments = parse_sameline_comments(&mut s)?;
    let mut meta_below = Vec::new();
    while let Some(meta) = parse_metadata(&mut s)? {
        meta_below.push(meta);
    }
    if let Some(event) = next_event(&mut s)? {
        return Err(event.into());
    }
    if let Some(Metadata::Newline) = meta_below.last() {
        meta_below.pop();
    }
    Ok(Root {
        meta_above,
        value: Value {
            token: typ,
            comments,
        },
        meta_below,
    })
}

fn parse_next_value<'a, I>(
    s: &mut Peekable<I>,
    remaining_depth: u8,
) -> Result<ValueToken<'a>, Error>
where
    I: Iterator<Item = ScanResult<'a>>,
{
    if let Some(event) = next_event(s)? {
        parse_value(s, event, remaining_depth)
    } else {
        Err(Error::UnexpectedEOF)
    }
}

fn parse_value<'a, I>(
    s: &mut Peekable<I>,
    event: Event<'a>,
    remaining_depth: u8,
) -> Result<ValueToken<'a>, Error>
where
    I: Iterator<Item = ScanResult<'a>>,
{
    let typ = match event.token {
        Token::ObjectStart => {
            if remaining_depth == 0 {
                return Err(Error::RecursionLimitExceeded);
            }
            parse_object(s, remaining_depth - 1)?
        }
        Token::ArrayStart => {
            if remaining_depth == 0 {
                return Err(Error::RecursionLimitExceeded);
            }
            parse_array(s, remaining_depth - 1)?
        }
        Token::Null => ValueToken::Null,
        Token::String(v) => ValueToken::String(v),
        Token::Number(v) => ValueToken::Number(v),
        Token::Bool(v) => ValueToken::Bool(v),
        _ => return Err(event.into()),
    };
    Ok(typ)
}

fn parse_object<'a, I>(s: &mut Peekable<I>, remaining_depth: u8) -> Result<ValueToken<'a>, Error>
where
    I: Iterator<Item = ScanResult<'a>>,
{
    skip_newlines(s)?;

    let mut vals = Vec::new();
    loop {
        while let Some(meta) = parse_metadata(s)? {
            vals.push(ObjectValue::Metadata(meta));
        }

        let event = match next_event(s)? {
            Some(event) => event,
            None => return Err(Error::UnexpectedEOF),
        };
        match event.token {
            Token::ObjectEnd => break,
            Token::String(key) => {
                skip_newlines(s)?;
                while let Some(meta) = parse_metadata(s)? {
                    vals.push(ObjectValue::Metadata(meta));
                }

                match next_event(s)? {
                    Some(Event {
                        token: Token::Colon,
                        range: _,
                    }) => {}
                    Some(event) => return Err(event.into()),
                    None => return Err(Error::UnexpectedEOF),
                }

                skip_newlines(s)?;
                while let Some(meta) = parse_metadata(s)? {
                    vals.push(ObjectValue::Metadata(meta));
                }

                let typ = parse_next_value(s, remaining_depth)?;
                let mut comments = Vec::new();

                let mut comma = false;
                while let Some(event) = peek_event(s)? {
                    match event.token {
                        Token::Newline => {
                            break;
                        }
                        Token::Comma => {
                            if comma {
                                return Err(event.into());
                            }
                            skip_event(s)?;
                            comma = true;
                        }
                        Token::LineComment(c) => {
                            skip_event(s)?;
                            comments.push(Comment::Line(c));
                        }
                        Token::BlockComment(c) => {
                            skip_event(s)?;
                            comments.push(Comment::Block(c));
                        }
                        _ => break,
                    }
                }

                vals.push(ObjectValue::KeyVal(
                    key,
                    Value {
                        token: typ,
                        comments,
                    },
                ));

                if !comma {
                    while let Some(meta) = parse_metadata(s)? {
                        vals.push(ObjectValue::Metadata(meta));
                    }
                    match next_event(s)? {
                        None => return Err(Error::UnexpectedEOF),
                        Some(event) => match event.token {
                            Token::Comma => {}
                            Token::ObjectEnd => break,
                            _ => return Err(event.into()),
                        },
                    }
                }
            }
            _ => return Err(event.into()),
        }
    }

    while let Some(ObjectValue::Metadata(Metadata::Newline)) = vals.last() {
        vals.pop();
    }

    Ok(ValueToken::Object(vals))
}

fn parse_array<'a, I>(s: &mut Peekable<I>, remaining_depth: u8) -> Result<ValueToken<'a>, Error>
where
    I: Iterator<Item = ScanResult<'a>>,
{
    skip_newlines(s)?;

    let mut vals = Vec::new();
    loop {
        while let Some(meta) = parse_metadata(s)? {
            vals.push(ArrayValue::Metadata(meta));
        }

        if let Some(event) = peek_event(s)? {
            if event.token == Token::ArrayEnd {
                skip_event(s)?;
                break;
            }
        }

        let typ = parse_next_value(s, remaining_depth)?;
        let mut comments = Vec::new();

        let mut comma = false;
        while let Some(event) = peek_event(s)? {
            match event.token {
                Token::Newline => {
                    break;
                }
                Token::Comma => {
                    if comma {
                        return Err(event.into());
                    }
                    skip_event(s)?;
                    comma = true;
                }
                Token::LineComment(c) => {
                    skip_event(s)?;
                    comments.push(Comment::Line(c));
                }
                Token::BlockComment(c) => {
                    skip_event(s)?;
                    comments.push(Comment::Block(c));
                }
                _ => break,
            }
        }

        vals.push(ArrayValue::ArrayVal(Value {
            token: typ,
            comments,
        }));

        if !comma {
            while let Some(meta) = parse_metadata(s)? {
                vals.push(ArrayValue::Metadata(meta));
            }
            match next_event(s)? {
                None => return Err(Error::UnexpectedEOF),
                Some(event) => match event.token {
                    Token::Comma => {}
                    Token::ArrayEnd => break,
                    _ => return Err(event.into()),
                },
            }
        }
    }

    while let Some(ArrayValue::Metadata(Metadata::Newline)) = vals.last() {
        vals.pop();
    }

    Ok(ValueToken::Array(vals))
}

fn parse_sameline_comments<'a, I>(s: &mut Peekable<I>) -> Result<Vec<Comment<'a>>, Error>
where
    I: Iterator<Item = ScanResult<'a>>,
{
    let mut out = Vec::new();
    while let Some(event) = peek_event(s)? {
        match event.token {
            Token::LineComment(c) => {
                skip_event(s)?;
                out.push(Comment::Line(c));
            }
            Token::BlockComment(c) => {
                skip_event(s)?;
                out.push(Comment::Block(c));
            }
            _ => break,
        }
    }
    Ok(out)
}

fn parse_metadata<'a, I>(s: &mut Peekable<I>) -> Result<Option<Metadata<'a>>, Error>
where
    I: Iterator<Item = ScanResult<'a>>,
{
    while let Some(event) = peek_event(s)? {
        match event.token {
            Token::LineComment(c) => {
                skip_event(s)?;
                return Ok(Some(Metadata::Comment(Comment::Line(c))));
            }
            Token::BlockComment(c) => {
                skip_event(s)?;
                return Ok(Some(Metadata::Comment(Comment::Block(c))));
            }
            Token::Newline => {
                skip_event(s)?;
                if skip_newlines(s)? > 0 {
                    return Ok(Some(Metadata::Newline));
                }
            }
            _ => break,
        }
    }
    Ok(None)
}

fn skip_event<'a, I>(s: &mut Peekable<I>) -> Result<(), Error>
where
    I: Iterator<Item = ScanResult<'a>>,
{
    next_event(s)?;
    Ok(())
}

fn next_event<'a, I>(s: &mut Peekable<I>) -> Result<Option<Event<'a>>, Error>
where
    I: Iterator<Item = ScanResult<'a>>,
{
    match s.next() {
        Some(Ok(event)) => Ok(Some(event)),
        Some(Err(err)) => Err(err),
        None => Ok(None),
    }
}

fn peek_event<'a, I>(s: &mut Peekable<I>) -> Result<Option<&Event<'a>>, Error>
where
    I: Iterator<Item = ScanResult<'a>>,
{
    match s.peek() {
        Some(Ok(event)) => Ok(Some(event)),
        None => Ok(None),
        Some(Err(err)) => Err(err.clone()),
    }
}

fn skip_newlines<'a, I>(s: &mut Peekable<I>) -> Result<usize, Error>
where
    I: Iterator<Item = ScanResult<'a>>,
{
    let mut newlines = 0;
    while let Some(event) = peek_event(s)? {
        if event.token != Token::Newline {
            break;
        }
        newlines += 1;
        skip_event(s)?;
    }
    Ok(newlines)
}

/// Strip all comments and newlines from the provided `Root` value.
pub fn strip_metadata(root: &mut Root) {
    root.meta_above.clear();
    root.meta_below.clear();
    strip_meta_value(&mut root.value);
}

fn strip_meta_value(value: &mut Value) {
    value.comments.clear();
    match value.token {
        ValueToken::Object(ref mut vals) => vals.retain_mut(|v| match v {
            ObjectValue::Metadata(_) => false,
            ObjectValue::KeyVal(_, ref mut v) => {
                strip_meta_value(v);
                true
            }
        }),
        ValueToken::Array(ref mut vals) => vals.retain_mut(|v| match v {
            ArrayValue::Metadata(_) => false,
            ArrayValue::ArrayVal(ref mut v) => {
                strip_meta_value(v);
                true
            }
        }),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse() {
        let input = r#"
        // This is a comment.
        // Second line.

        // Break, than third.

        { // Object start.

            "key1": "val1", // Same line comment.
            "k": "v",
            // Next line comment.
            "arr_key": [ // Array start.

                "val1"
                ,
                100 // Before comma
                ,

                // True.
                true,
            ],

            // And another.
        "key2": { "nested": // And another one.
        100, "value": true, "third": "this"

        // Weird comment before comma.
        , "is": "a", "v":{"another" :"object",},},
        } // Trailing comment."#;

        let expected = Root {
            meta_above: vec![
                Metadata::Comment(Comment::Line(" This is a comment.")),
                Metadata::Comment(Comment::Line(" Second line.")),
                Metadata::Newline,
                Metadata::Comment(Comment::Line(" Break, than third.")),
                Metadata::Newline,
            ],
            value: Value {
                token: ValueToken::Object(vec![
                    ObjectValue::Metadata(Metadata::Comment(Comment::Line(" Object start."))),
                    ObjectValue::Metadata(Metadata::Newline),
                    ObjectValue::KeyVal(
                        "key1",
                        Value {
                            token: ValueToken::String("val1"),
                            comments: vec![Comment::Line(" Same line comment.")],
                        },
                    ),
                    ObjectValue::KeyVal(
                        "k",
                        Value {
                            token: ValueToken::String("v"),
                            comments: vec![],
                        },
                    ),
                    ObjectValue::Metadata(Metadata::Comment(Comment::Line(" Next line comment."))),
                    ObjectValue::KeyVal(
                        "arr_key",
                        Value {
                            token: ValueToken::Array(vec![
                                ArrayValue::Metadata(Metadata::Comment(Comment::Line(
                                    " Array start.",
                                ))),
                                ArrayValue::Metadata(Metadata::Newline),
                                ArrayValue::ArrayVal(Value {
                                    token: ValueToken::String("val1"),
                                    comments: vec![],
                                }),
                                ArrayValue::ArrayVal(Value {
                                    token: ValueToken::Number("100"),
                                    comments: vec![Comment::Line(" Before comma")],
                                }),
                                ArrayValue::Metadata(Metadata::Newline),
                                ArrayValue::Metadata(Metadata::Comment(Comment::Line(" True."))),
                                ArrayValue::ArrayVal(Value {
                                    token: ValueToken::Bool(true),
                                    comments: vec![],
                                }),
                            ]),
                            comments: vec![],
                        },
                    ),
                    ObjectValue::Metadata(Metadata::Newline),
                    ObjectValue::Metadata(Metadata::Comment(Comment::Line(" And another."))),
                    ObjectValue::KeyVal(
                        "key2",
                        Value {
                            token: ValueToken::Object(vec![
                                ObjectValue::Metadata(Metadata::Comment(Comment::Line(
                                    " And another one.",
                                ))),
                                ObjectValue::KeyVal(
                                    "nested",
                                    Value {
                                        token: ValueToken::Number("100"),
                                        comments: vec![],
                                    },
                                ),
                                ObjectValue::KeyVal(
                                    "value",
                                    Value {
                                        token: ValueToken::Bool(true),
                                        comments: vec![],
                                    },
                                ),
                                ObjectValue::KeyVal(
                                    "third",
                                    Value {
                                        token: ValueToken::String("this"),
                                        comments: vec![],
                                    },
                                ),
                                ObjectValue::Metadata(Metadata::Newline),
                                ObjectValue::Metadata(Metadata::Comment(Comment::Line(
                                    " Weird comment before comma.",
                                ))),
                                ObjectValue::KeyVal(
                                    "is",
                                    Value {
                                        token: ValueToken::String("a"),
                                        comments: vec![],
                                    },
                                ),
                                ObjectValue::KeyVal(
                                    "v",
                                    Value {
                                        token: ValueToken::Object(vec![ObjectValue::KeyVal(
                                            "another",
                                            Value {
                                                token: ValueToken::String("object"),
                                                comments: vec![],
                                            },
                                        )]),
                                        comments: vec![],
                                    },
                                ),
                            ]),
                            comments: vec![],
                        },
                    ),
                ]),
                comments: vec![Comment::Line(" Trailing comment.")],
            },
            meta_below: vec![],
        };

        let root = parse(input).expect("unexpected parsing error");
        assert_eq!(root, expected);
    }

    #[test]
    fn test_strip_metadata() {
        let input = r#"
// Above comment

{
  // Object comment
  "a": [
    // Array comment

    1, // Inline array comment
    {"nested": true} // Nested object comment
  ], // Array inline comment
  "b": "val" // Value comment
} // Root inline comment

// Below comment
"#;
        let mut root = parse(input).expect("unexpected parsing error");
        strip_metadata(&mut root);

        let expected = Root {
            meta_above: vec![],
            value: Value {
                token: ValueToken::Object(vec![
                    ObjectValue::KeyVal(
                        "a",
                        Value {
                            token: ValueToken::Array(vec![
                                ArrayValue::ArrayVal(Value {
                                    token: ValueToken::Number("1"),
                                    comments: vec![],
                                }),
                                ArrayValue::ArrayVal(Value {
                                    token: ValueToken::Object(vec![ObjectValue::KeyVal(
                                        "nested",
                                        Value {
                                            token: ValueToken::Bool(true),
                                            comments: vec![],
                                        },
                                    )]),
                                    comments: vec![],
                                }),
                            ]),
                            comments: vec![],
                        },
                    ),
                    ObjectValue::KeyVal(
                        "b",
                        Value {
                            token: ValueToken::String("val"),
                            comments: vec![],
                        },
                    ),
                ]),
                comments: vec![],
            },
            meta_below: vec![],
        };
        assert_eq!(root, expected);
    }

    #[test]
    fn test_recursion_limit_boundary() {
        let depth = usize::from(RECURSION_LIMIT);

        let ok_arrays = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        assert!(parse(&ok_arrays).is_ok());

        let err_arrays = format!("{}{}", "[".repeat(depth + 1), "]".repeat(depth + 1));
        assert_eq!(parse(&err_arrays), Err(Error::RecursionLimitExceeded));

        let ok_objects = format!("{}{}{}", "{\"a\":".repeat(depth), "1", "}".repeat(depth));
        assert!(parse(&ok_objects).is_ok());

        let err_objects = format!(
            "{}{}{}",
            "{\"a\":".repeat(depth + 1),
            "1",
            "}".repeat(depth + 1)
        );
        assert_eq!(parse(&err_objects), Err(Error::RecursionLimitExceeded));

        // Mixed array/object nesting at depth 128 succeeds and depth 129 fails
        let pairs = depth / 2;
        let ok_mixed = format!("{}{}{}", "[{\"a\":".repeat(pairs), "1", "}]".repeat(pairs));
        assert!(parse(&ok_mixed).is_ok());

        let err_mixed = format!("[{ok_mixed}]");
        assert_eq!(parse(&err_mixed), Err(Error::RecursionLimitExceeded));
    }

    #[test]
    fn test_parse_errors() {
        use crate::error::TokenType;

        // Trailing tokens after root
        assert_eq!(
            parse("true false"),
            Err(Error::UnexpectedToken(5..10, TokenType::Bool))
        );
        assert_eq!(
            parse("{} []"),
            Err(Error::UnexpectedToken(3..4, TokenType::ArrayStart))
        );

        // Missing colon in object
        assert_eq!(
            parse(r#"{"a" 1}"#),
            Err(Error::UnexpectedToken(5..6, TokenType::Number))
        );

        // Double comma in array and object
        assert_eq!(
            parse("[1,, 2]"),
            Err(Error::UnexpectedToken(3..4, TokenType::Comma))
        );
        assert_eq!(
            parse(r#"{"a": 1,, "b": 2}"#),
            Err(Error::UnexpectedToken(8..9, TokenType::Comma))
        );

        // Empty input
        assert_eq!(parse(""), Err(Error::UnexpectedEOF));
        assert_eq!(parse("   \n\t  "), Err(Error::UnexpectedEOF));

        // Comment-only input
        assert_eq!(parse("// just a comment\n"), Err(Error::UnexpectedEOF));
        assert_eq!(parse("/* block comment */"), Err(Error::UnexpectedEOF));
    }
}
