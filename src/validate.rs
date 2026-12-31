//! Validate JSON(C) without creating an AST.

use std::{
    collections::VecDeque,
    iter::{FusedIterator, Peekable},
};

use crate::{
    scanner::{Event, ScanResult, Token},
    Error,
};

const MAX_RECURSION: usize = 129; // 128 + 1 for the root value itself.

/// Trait that can be used to validate an `Iterator` of [ScanResult]s.
pub trait ValidateIter<'a>: Iterator<Item = ScanResult<'a>> {
    fn validate(self) -> Validate<'a, Self>
    where
        Self: std::marker::Sized,
    {
        Validate::new(self)
    }
}

impl<'a, I: Iterator<Item = ScanResult<'a>>> ValidateIter<'a> for I {}

#[derive(Clone, Copy, Debug)]
enum State {
    Array(ArrayState),
    Object(ObjectState),
    Value,
}

#[derive(Clone, Copy, Debug)]
enum ArrayState {
    Start,
    Value,
    Comma,
}

#[derive(Clone, Copy, Debug)]
enum ObjectState {
    Start,
    Key,
    Colon,
    Value,
    Comma,
}

struct Stack {
    data: [State; MAX_RECURSION],
    len: usize,
}

impl Stack {
    fn new() -> Self {
        Self {
            data: [State::Value; MAX_RECURSION],
            len: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn last(&self) -> Option<&State> {
        self.len.checked_sub(1).map(|i| &self.data[i])
    }

    fn last_mut(&mut self) -> Option<&mut State> {
        self.len.checked_sub(1).map(|i| &mut self.data[i])
    }

    fn try_push(&mut self, state: State) -> Result<(), Error> {
        if self.len < MAX_RECURSION {
            self.data[self.len] = state;
            self.len += 1;
            Ok(())
        } else {
            Err(Error::RecursionLimitExceeded)
        }
    }

    fn pop(&mut self) -> Option<State> {
        if self.len > 0 {
            self.len -= 1;
            Some(self.data[self.len])
        } else {
            None
        }
    }
}

/// Validate an `Iterator` of [ScanResult]s without building an AST
/// [crate::ast::Root] struct.
///
/// Trailing commas in arrays and objects are accepted and stripped from the
/// yielded token stream. Comments and newlines following a comma (including a
/// stripped trailing comma) are preserved in order.
pub struct Validate<'a, I: Iterator<Item = ScanResult<'a>>> {
    iter: Peekable<I>,
    done: bool,
    stack: Stack,
    buffered: VecDeque<Event<'a>>,
}

impl<'a, I> Iterator for Validate<'a, I>
where
    I: Iterator<Item = ScanResult<'a>>,
{
    type Item = ScanResult<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        match self.next_option() {
            Some(Ok(event)) => Some(Ok(event)),
            Some(Err(err)) => {
                self.done = true;
                Some(Err(err))
            }
            None => {
                self.done = true;
                None
            }
        }
    }
}

impl<'a, I> FusedIterator for Validate<'a, I> where I: Iterator<Item = ScanResult<'a>> {}

impl<'a, I> Validate<'a, I>
where
    I: Iterator<Item = ScanResult<'a>>,
{
    /// Wrap the provided `Iterator` to ensure that the input is valid JSON(C).
    pub fn new(iter: I) -> Self {
        Self {
            iter: iter.peekable(),
            done: false,
            stack: Stack::new(),
            buffered: VecDeque::new(),
        }
    }

    fn next_option(&mut self) -> Option<ScanResult<'a>> {
        match self.get_next() {
            Ok(Some(res)) => Some(Ok(res)),
            Ok(None) => match self.stack.pop() {
                Some(State::Value) => {
                    if self.stack.is_empty() {
                        None
                    } else {
                        Some(Err(Error::UnexpectedEOF))
                    }
                }
                _ => Some(Err(Error::UnexpectedEOF)),
            },
            Err(err) => Some(Err(err)),
        }
    }

    fn get_next(&mut self) -> Result<Option<Event<'a>>, Error> {
        if let Some(event) = self.buffered.pop_front() {
            return Ok(Some(event));
        }

        if let Some(event) = self.next_event()? {
            match event.token {
                Token::ObjectStart => {
                    let state = match self.stack.last() {
                        Some(State::Array(ArrayState::Start | ArrayState::Comma)) => {
                            State::Array(ArrayState::Value)
                        }
                        Some(State::Object(ObjectState::Colon)) => {
                            State::Object(ObjectState::Value)
                        }
                        None => State::Value,
                        _ => return Err(event.into()),
                    };
                    self.set_last_state(state);
                    self.stack.try_push(State::Object(ObjectState::Start))?;
                }
                Token::ObjectEnd => {
                    if !matches!(
                        self.stack.last(),
                        Some(
                            State::Object(ObjectState::Start)
                                | State::Object(ObjectState::Value)
                                | State::Object(ObjectState::Comma)
                        )
                    ) {
                        return Err(event.into());
                    }
                    self.stack.pop();
                }
                Token::ArrayStart => {
                    let state = match self.stack.last() {
                        Some(State::Array(ArrayState::Start | ArrayState::Comma)) => {
                            State::Array(ArrayState::Value)
                        }
                        Some(State::Object(ObjectState::Colon)) => {
                            State::Object(ObjectState::Value)
                        }
                        None => State::Value,
                        _ => return Err(event.into()),
                    };
                    self.set_last_state(state);
                    self.stack.try_push(State::Array(ArrayState::Start))?;
                }
                Token::ArrayEnd => {
                    if !matches!(
                        self.stack.last(),
                        Some(
                            State::Array(ArrayState::Start)
                                | State::Array(ArrayState::Value)
                                | State::Array(ArrayState::Comma)
                        )
                    ) {
                        return Err(event.into());
                    }
                    self.stack.pop();
                }
                Token::Comma => {
                    let (next, expected_closer) = match self.stack.last() {
                        Some(State::Object(ObjectState::Value)) => {
                            (State::Object(ObjectState::Comma), Token::ObjectEnd)
                        }
                        Some(State::Array(ArrayState::Value)) => {
                            (State::Array(ArrayState::Comma), Token::ArrayEnd)
                        }
                        _ => return Err(event.into()),
                    };
                    self.set_last_state(next);
                    if self.is_trailing_comma(&expected_closer) {
                        return self.get_next();
                    }
                }
                Token::Colon => match self.stack.last_mut() {
                    Some(state) => match state {
                        State::Object(ObjectState::Key) => {
                            *state = State::Object(ObjectState::Colon)
                        }
                        _ => return Err(event.into()),
                    },
                    _ => return Err(event.into()),
                },
                Token::Null | Token::Number(_) | Token::Bool(_) => self.handle_value(&event)?,
                Token::String(_) => match self.stack.last() {
                    Some(State::Object(ObjectState::Start | ObjectState::Comma)) => {
                        self.set_last_state(State::Object(ObjectState::Key));
                    }
                    _ => self.handle_value(&event)?,
                },
                _ => {}
            }
            Ok(Some(event))
        } else {
            Ok(None)
        }
    }

    fn handle_value(&mut self, event: &Event) -> Result<(), Error> {
        match self.stack.last_mut() {
            Some(state) => match state {
                State::Array(ArrayState::Start | ArrayState::Comma) => {
                    *state = State::Array(ArrayState::Value);
                }
                State::Object(ObjectState::Colon) => *state = State::Object(ObjectState::Value),
                _ => return Err(event.into()),
            },
            None => self.stack.try_push(State::Value)?,
        }
        Ok(())
    }

    fn set_last_state(&mut self, typ: State) {
        if let Some(state) = self.stack.last_mut() {
            *state = typ;
        } else {
            let _ = self.stack.try_push(typ);
        }
    }

    fn is_trailing_comma(&mut self, expected_closer: &Token<'_>) -> bool {
        loop {
            match self.iter.peek() {
                Some(Ok(event)) => {
                    if matches!(
                        event.token,
                        Token::LineComment(_) | Token::BlockComment(_) | Token::Newline
                    ) {
                        if let Some(Ok(event)) = self.iter.next() {
                            self.buffered.push_back(event);
                        }
                    } else {
                        return event.token == *expected_closer;
                    }
                }
                Some(Err(_)) | None => return false,
            }
        }
    }

    fn next_event(&mut self) -> Result<Option<Event<'a>>, Error> {
        match self.iter.next() {
            Some(Ok(event)) => Ok(Some(event)),
            Some(Err(err)) => Err(err),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::{Event, Scanner, Token};

    fn collect_tokens(input: &str) -> Result<Vec<Token<'_>>, Error> {
        Validate::new(Scanner::new(input))
            .map(|res| res.map(|e| e.token))
            .collect()
    }

    #[test]
    fn test_validate() {
        let input = r#"{"key":true}"#;
        let expected = vec![
            Event {
                token: Token::ObjectStart,
                range: 0..1,
            },
            Event {
                token: Token::String("key"),
                range: 1..6,
            },
            Event {
                token: Token::Colon,
                range: 6..7,
            },
            Event {
                token: Token::Bool(true),
                range: 7..11,
            },
            Event {
                token: Token::ObjectEnd,
                range: 11..12,
            },
        ];

        let iter = Validate::new(Scanner::new(input));
        let out = iter.map(|v| v.unwrap()).collect::<Vec<_>>();
        assert_eq!(out, expected);
    }

    #[test]
    fn test_validate_fail() {
        let input = r#"{"key":true"#;
        let iter = Validate::new(Scanner::new(input));
        let result: Result<Vec<_>, _> = iter.collect();
        assert_eq!(result, Err(crate::Error::UnexpectedEOF));
    }

    #[test]
    fn test_fused_after_eof() {
        let mut iter = Validate::new(Scanner::new("true"));
        assert!(matches!(
            iter.next(),
            Some(Ok(Event {
                token: Token::Bool(true),
                ..
            }))
        ));
        assert_eq!(iter.next(), None);
        assert_eq!(iter.next(), None);
        assert_eq!(iter.next(), None);
    }

    #[test]
    fn test_fused_after_error() {
        let mut iter = Validate::new(Scanner::new("[1, }"));
        assert!(matches!(iter.next(), Some(Ok(_)))); // [
        assert!(matches!(iter.next(), Some(Ok(_)))); // 1
        assert!(matches!(
            iter.next(),
            Some(Ok(Event {
                token: Token::Comma,
                ..
            }))
        )); // ,
        assert!(matches!(iter.next(), Some(Err(_)))); // unexpected }
        assert_eq!(iter.next(), None);
        assert_eq!(iter.next(), None);
    }

    #[test]
    fn test_comments_and_newlines_after_non_trailing_comma() {
        let tokens = collect_tokens("[1, // c\n 2]").unwrap();
        assert_eq!(
            tokens,
            vec![
                Token::ArrayStart,
                Token::Number("1"),
                Token::Comma,
                Token::LineComment(" c"),
                Token::Newline,
                Token::Number("2"),
                Token::ArrayEnd,
            ]
        );

        let tokens = collect_tokens(r#"{"a": 1, /* c */ "b": 2}"#).unwrap();
        assert_eq!(
            tokens,
            vec![
                Token::ObjectStart,
                Token::String("a"),
                Token::Colon,
                Token::Number("1"),
                Token::Comma,
                Token::BlockComment(" c "),
                Token::String("b"),
                Token::Colon,
                Token::Number("2"),
                Token::ObjectEnd,
            ]
        );
    }

    #[test]
    fn test_comments_and_newlines_after_trailing_comma() {
        let tokens = collect_tokens("[1, // c\n]").unwrap();
        assert_eq!(
            tokens,
            vec![
                Token::ArrayStart,
                Token::Number("1"),
                Token::LineComment(" c"),
                Token::Newline,
                Token::ArrayEnd,
            ]
        );

        let tokens = collect_tokens(r#"{"a": 1, /* c */ }"#).unwrap();
        assert_eq!(
            tokens,
            vec![
                Token::ObjectStart,
                Token::String("a"),
                Token::Colon,
                Token::Number("1"),
                Token::BlockComment(" c "),
                Token::ObjectEnd,
            ]
        );

        let tokens = collect_tokens("[{\"a\": 1, // c1\n}, // c2\n]").unwrap();
        assert_eq!(
            tokens,
            vec![
                Token::ArrayStart,
                Token::ObjectStart,
                Token::String("a"),
                Token::Colon,
                Token::Number("1"),
                Token::LineComment(" c1"),
                Token::Newline,
                Token::ObjectEnd,
                Token::LineComment(" c2"),
                Token::Newline,
                Token::ArrayEnd,
            ]
        );
    }

    #[test]
    fn test_eof_and_consecutive_commas_after_comment() {
        assert_eq!(collect_tokens("[1, // c\n"), Err(Error::UnexpectedEOF));
        assert!(matches!(
            collect_tokens("[1, // c\n , 2]"),
            Err(Error::UnexpectedToken { .. })
        ));
    }

    #[test]
    fn test_invalid_tokens_after_trailing_comma() {
        assert!(matches!(
            collect_tokens("[1, }"),
            Err(Error::UnexpectedToken { .. })
        ));
        assert!(matches!(
            collect_tokens(r#"{"a": 1, ]"#),
            Err(Error::UnexpectedToken { .. })
        ));
        assert!(matches!(
            collect_tokens(r#"{"a": 1, /* c */ ]"#),
            Err(Error::UnexpectedToken { .. })
        ));
    }

    #[test]
    fn test_scanner_error_after_comma_is_preserved() {
        let err = collect_tokens("[1, // c\n @").unwrap_err();
        assert_eq!(err, Error::UnexpectedCharacter(10, '@'));

        let err = collect_tokens("[1, /* unterminated").unwrap_err();
        assert_eq!(err, Error::UnexpectedEOF);
    }

    #[test]
    fn test_trailing_tokens_after_root_value() {
        assert!(matches!(
            collect_tokens("{} {}"),
            Err(Error::UnexpectedToken { .. })
        ));
        assert!(matches!(
            collect_tokens("1 2"),
            Err(Error::UnexpectedToken { .. })
        ));
    }

    #[test]
    fn test_empty_and_comment_only_input() {
        assert_eq!(collect_tokens(""), Err(Error::UnexpectedEOF));
        assert_eq!(collect_tokens("   \n\t  "), Err(Error::UnexpectedEOF));
        assert_eq!(
            collect_tokens("// just a comment\n/* and another */"),
            Err(Error::UnexpectedEOF)
        );
    }

    #[test]
    fn test_recursion_limit_boundary() {
        let ok_arrays = format!("{}{}", "[".repeat(128), "]".repeat(128));
        assert!(collect_tokens(&ok_arrays).is_ok());

        let too_deep_arrays = format!("{}{}", "[".repeat(129), "]".repeat(129));
        assert_eq!(
            collect_tokens(&too_deep_arrays),
            Err(Error::RecursionLimitExceeded)
        );

        let ok_objects = format!(
            "{}{}",
            r#"{"a":"#.repeat(127),
            "{}".to_owned() + &"}".repeat(127)
        );
        assert!(collect_tokens(&ok_objects).is_ok());

        let too_deep_objects = format!(
            "{}{}",
            r#"{"a":"#.repeat(128),
            "{}".to_owned() + &"}".repeat(128)
        );
        assert_eq!(
            collect_tokens(&too_deep_objects),
            Err(Error::RecursionLimitExceeded)
        );
    }
}
