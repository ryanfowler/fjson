//! Format `Root` values to JSONC or pretty/compact JSON.

use std::fmt::{Error, Write};

use unicode_width::UnicodeWidthStr;

use crate::{
    ast::{ArrayValue, Comment, Metadata, ObjectValue, Root, Value, ValueToken},
    scanner::{ScanResult, Token},
    validate::ValidateIter,
};

/// Options represents the customizations that can be made when formatting.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Options<'a> {
    indent: &'a str,
    line_length: usize,
    max_object_pairs_per_line: usize,
    max_array_values_per_line: usize,
    trailing_commas: bool,
    final_newline: bool,
}

impl Default for Options<'_> {
    fn default() -> Self {
        Self {
            indent: "  ",
            line_length: 80,
            max_object_pairs_per_line: 1,
            max_array_values_per_line: 4,
            trailing_commas: false,
            final_newline: true,
        }
    }
}

impl<'a> Options<'a> {
    /// Creates a new `Options` with default settings.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the indent to the provided string. The default is two spaces.
    pub fn with_indent(self, s: &'a str) -> Self {
        Self { indent: s, ..self }
    }

    /// Sets the line length that objects and arrays will wrap on. The default
    /// is 80 characters.
    pub fn with_line_length(self, n: usize) -> Self {
        Self {
            line_length: n,
            ..self
        }
    }

    /// Sets the maximum number of object key/value pairs that can appear on the
    /// same line. The default is 1.
    pub fn with_max_object_pairs_per_line(self, n: usize) -> Self {
        Self {
            max_object_pairs_per_line: n,
            ..self
        }
    }

    /// Sets the maximum number of array values that can appear on the same
    /// line. The default is 4.
    pub fn with_max_array_values_per_line(self, n: usize) -> Self {
        Self {
            max_array_values_per_line: n,
            ..self
        }
    }

    /// Sets whether to include a trailing comma on the last value in multi-line
    /// objects and arrays. The default is `false`.
    pub fn with_trailing_commas(self, trailing_commas: bool) -> Self {
        Self {
            trailing_commas,
            ..self
        }
    }

    /// Sets whether to include a trailing newline at the end of the output. The
    /// default is `true`.
    pub fn with_final_newline(self, final_newline: bool) -> Self {
        Self {
            final_newline,
            ..self
        }
    }
}

/// Computes the display width of a string, using a fast path for printable
/// ASCII strings.
fn display_width(s: &str) -> usize {
    if s.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        s.len()
    } else {
        s.width()
    }
}

/// Serializes/formats the provided JSON [Root] value to the writer as "jsonc".
///
/// The output will be formatted according to a number of rules and is intended
/// for human viewing.
pub fn write_jsonc<W: Write>(w: &mut W, root: &Root) -> Result<(), Error> {
    write_jsonc_opts(w, root, &Options::default())
}

/// Serializes/formats the provided JSON [Root] value to the writer as "jsonc"
/// using the formatting options.
///
/// The output written to `w` is intended for human viewing.
pub fn write_jsonc_opts<W: Write>(w: &mut W, root: &Root, opts: &Options) -> Result<(), Error> {
    let mut ctx = Context {
        w,
        current_line_width: 0,
        indent_width: display_width(opts.indent),
        opts: *opts,
    };
    for meta in &root.meta_above {
        ctx.write_metadata(meta)?;
        ctx.write_newline()?;
    }
    ctx.write_value(&root.value.token, 0, false)?;
    ctx.write_comments(&root.value.comments)?;
    for meta in &root.meta_below {
        ctx.write_newline()?;
        ctx.write_metadata(meta)?;
    }
    if opts.final_newline {
        ctx.write_newline()?;
    }
    Ok(())
}

struct Context<'a, W: Write> {
    w: &'a mut W,
    current_line_width: usize,
    indent_width: usize,
    opts: Options<'a>,
}

impl<'a, W: Write> Context<'a, W> {
    fn write_value(
        &mut self,
        value: &ValueToken,
        indent: usize,
        allow_sameline: bool,
    ) -> Result<(), Error> {
        match value {
            ValueToken::Object(vals) => self.write_json_object(vals, indent, allow_sameline),
            ValueToken::Array(vals) => self.write_json_array(vals, indent, allow_sameline),
            ValueToken::String(v) => self.write_json_string(v),
            ValueToken::Number(v) => self.write_ascii_str(v),
            ValueToken::Bool(v) => self.write_json_bool(*v),
            ValueToken::Null => self.write_ascii_str("null"),
        }
    }

    fn write_json_object(
        &mut self,
        vals: &[ObjectValue],
        indent: usize,
        allow_sameline: bool,
    ) -> Result<(), Error> {
        let length = vals.len();
        let same_line = allow_sameline
            && self.opts.line_length > self.current_line_width()
            && self
                .can_fit_object(vals, self.opts.line_length - self.current_line_width())
                .is_some();
        let last_val_idx = vals
            .iter()
            .rposition(|v| matches!(v, ObjectValue::KeyVal(_, _)));

        self.write_ascii_char('{')?;
        for (i, val) in vals.iter().enumerate() {
            if same_line {
                self.write_ascii_char(' ')?;
            } else {
                self.write_newline()?;
                match val {
                    ObjectValue::Metadata(Metadata::Newline) => {}
                    _ => self.write_indent(indent + 1)?,
                }
            }
            match val {
                ObjectValue::KeyVal(k, v) => {
                    self.write_json_string(k)?;
                    self.write_ascii_str(": ")?;
                    self.write_value(&v.token, indent + 1, true)?;
                    let is_last = Some(i) == last_val_idx;
                    if !is_last || (self.opts.trailing_commas && !same_line) {
                        self.write_ascii_char(',')?;
                    }
                    self.write_comments(&v.comments)?;
                }
                ObjectValue::Metadata(meta) => self.write_metadata(meta)?,
            }
        }
        if length > 0 {
            if same_line {
                self.write_ascii_char(' ')?;
            } else {
                self.write_newline()?;
                self.write_indent(indent)?;
            }
        }
        self.write_ascii_char('}')
    }

    fn write_json_array(
        &mut self,
        vals: &[ArrayValue],
        indent: usize,
        allow_sameline: bool,
    ) -> Result<(), Error> {
        let length = vals.len();
        let same_line = allow_sameline
            && self.opts.line_length > self.current_line_width()
            && self
                .can_fit_array(vals, self.opts.line_length - self.current_line_width())
                .is_some();
        let last_val_idx = vals
            .iter()
            .rposition(|v| matches!(v, ArrayValue::ArrayVal(_)));

        self.write_ascii_char('[')?;
        for (i, val) in vals.iter().enumerate() {
            if same_line {
                if i > 0 {
                    self.write_ascii_char(' ')?;
                }
            } else {
                self.write_newline()?;
                match val {
                    ArrayValue::Metadata(Metadata::Newline) => {}
                    _ => self.write_indent(indent + 1)?,
                }
            }
            match val {
                ArrayValue::ArrayVal(v) => {
                    self.write_value(&v.token, indent + 1, true)?;
                    let is_last = Some(i) == last_val_idx;
                    if !is_last || (self.opts.trailing_commas && !same_line) {
                        self.write_ascii_char(',')?;
                    }
                    self.write_comments(&v.comments)?;
                }
                ArrayValue::Metadata(meta) => self.write_metadata(meta)?,
            }
        }
        if length > 0 && !same_line {
            self.write_newline()?;
            self.write_indent(indent)?;
        }
        self.write_ascii_char(']')
    }

    fn write_json_bool(&mut self, v: bool) -> Result<(), Error> {
        if v {
            self.write_ascii_str("true")
        } else {
            self.write_ascii_str("false")
        }
    }

    fn current_line_width(&self) -> usize {
        self.current_line_width
    }

    fn write_metadata(&mut self, meta: &Metadata) -> Result<(), Error> {
        if let Metadata::Comment(c) = meta {
            self.write_comment(c)?;
        }
        Ok(())
    }

    fn write_comments(&mut self, cs: &[Comment]) -> Result<(), Error> {
        for comment in cs {
            self.write_ascii_char(' ')?;
            self.write_comment(comment)?;
        }
        Ok(())
    }

    fn write_comment(&mut self, comment: &Comment) -> Result<(), Error> {
        match comment {
            Comment::Block(c) => {
                self.write_ascii_str("/*")?;
                if let Some(i) = c.rfind('\n') {
                    // If the block comment contains newlines, write directly
                    // and set the line width from only the final line.
                    self.w.write_str(c)?;
                    self.current_line_width = display_width(&c[(i + 1)..]);
                } else {
                    self.write_str(c)?;
                }
                self.write_ascii_str("*/")
            }
            Comment::Line(c) => {
                self.write_ascii_str("//")?;
                self.write_str(c)
            }
        }
    }

    fn write_json_string(&mut self, s: &str) -> Result<(), Error> {
        self.write_ascii_char('"')?;
        self.write_str(s)?;
        self.write_ascii_char('"')
    }

    fn write_indent(&mut self, n: usize) -> Result<(), Error> {
        for _ in 0..n {
            self.w.write_str(self.opts.indent)?;
        }
        self.current_line_width += n * self.indent_width;
        Ok(())
    }

    fn write_str(&mut self, s: &str) -> Result<(), Error> {
        self.w.write_str(s)?;
        self.current_line_width += display_width(s);
        Ok(())
    }

    fn write_ascii_str(&mut self, s: &str) -> Result<(), Error> {
        debug_assert!(s.bytes().all(|b| (0x20..=0x7E).contains(&b)));
        self.w.write_str(s)?;
        self.current_line_width += s.len();
        Ok(())
    }

    fn write_newline(&mut self) -> Result<(), Error> {
        self.w.write_char('\n')?;
        self.current_line_width = 0;
        Ok(())
    }

    fn write_ascii_char(&mut self, c: char) -> Result<(), Error> {
        debug_assert!(c.is_ascii() && !c.is_ascii_control());
        self.w.write_char(c)?;
        self.current_line_width += 1;
        Ok(())
    }

    fn can_fit_value(&self, val: &ValueToken, space: usize) -> Option<usize> {
        let width = match val {
            ValueToken::Object(_) | ValueToken::Array(_) => return None,
            ValueToken::String(v) => 2usize.checked_add(display_width(v))?,
            ValueToken::Number(v) => v.len(),
            ValueToken::Bool(true) | ValueToken::Null => 4,
            ValueToken::Bool(false) => 5,
        };
        space.checked_sub(width)
    }

    fn can_fit_object(&self, vals: &[ObjectValue], space: usize) -> Option<usize> {
        let num_vals = vals.len();
        if num_vals > self.opts.max_object_pairs_per_line {
            return None;
        }

        let mut remaining = space.checked_sub(2)?; // For object start/close.
        if num_vals > 0 {
            // Object padding + (key quotes + colon + padding) * values + (comma + padding) * (values - 1).
            let overhead = num_vals.checked_mul(6)?;
            remaining = remaining.checked_sub(overhead)?;
        }
        for val in vals {
            match val {
                ObjectValue::Metadata(_) => return None,
                ObjectValue::KeyVal(k, v) => {
                    if !v.comments.is_empty() {
                        return None;
                    }
                    remaining = remaining.checked_sub(display_width(k))?;
                    remaining = self.can_fit_value(&v.token, remaining)?;
                }
            }
        }

        Some(remaining)
    }

    fn can_fit_array(&self, vals: &[ArrayValue], space: usize) -> Option<usize> {
        let num_vals = vals.len();
        if num_vals > self.opts.max_array_values_per_line {
            return None;
        }

        let mut remaining = space.checked_sub(2)?; // For array start/close.
        if num_vals > 0 {
            // (comma + padding) * (values - 1).
            let overhead = (num_vals - 1).checked_mul(2)?;
            remaining = remaining.checked_sub(overhead)?;
        }
        for val in vals {
            match val {
                ArrayValue::Metadata(_) => return None,
                ArrayValue::ArrayVal(v) => {
                    if !v.comments.is_empty() {
                        return None;
                    }
                    remaining = self.can_fit_value(&v.token, remaining)?;
                }
            }
        }

        Some(remaining)
    }
}

/// Serializes/formats the provided `Iterator` of [ScanResult]s to the writer.
///
/// This function will ensure that the provided input is validate JSON(C),
/// returning any error encountered.
///
/// Note: It's more efficient to use this function to serialize compact JSON
/// from an input than parsing a [Root] struct and using the
/// [write_json_compact] function.
pub fn write_json_compact_iter<'a, W, I>(w: &mut W, iter: I) -> Result<(), crate::Error>
where
    W: Write,
    I: Iterator<Item = ScanResult<'a>>,
{
    for result in iter.validate() {
        let event = result?;
        match event.token {
            Token::ObjectStart => w.write_char('{')?,
            Token::ObjectEnd => w.write_char('}')?,
            Token::ArrayStart => w.write_char('[')?,
            Token::ArrayEnd => w.write_char(']')?,
            Token::Comma => w.write_char(',')?,
            Token::Colon => w.write_char(':')?,
            Token::Null => w.write_str("null")?,
            Token::String(v) => {
                w.write_char('"')?;
                w.write_str(v)?;
                w.write_char('"')?;
            }
            Token::Number(v) => w.write_str(v)?,
            Token::Bool(v) => w.write_str(if v { "true" } else { "false" })?,
            _ => {}
        }
    }
    Ok(())
}

/// Serializes/formats the provided JSON [Root] value to the writer as valid
/// JSON.
///
/// The output will be formatted as valid, compact JSON; intended for
/// consumption by computers.
///
/// Note: It's more efficient to use the [write_json_compact_iter] function to
/// serialize compact JSON from an input than parsing a [Root] struct and using
/// this function.
pub fn write_json_compact<W: Write>(w: &mut W, root: &Root) -> Result<(), Error> {
    write_json_value_compact(w, &root.value)
}

fn write_json_value_compact<W: Write>(w: &mut W, value: &Value) -> Result<(), Error> {
    match &value.token {
        ValueToken::Object(vals) => {
            w.write_char('{')?;
            let mut first = true;
            for val in vals {
                if let ObjectValue::KeyVal(k, v) = val {
                    if first {
                        first = false;
                    } else {
                        w.write_char(',')?;
                    }
                    w.write_char('"')?;
                    w.write_str(k)?;
                    w.write_str("\":")?;
                    write_json_value_compact(w, v)?;
                }
            }
            w.write_char('}')?;
        }
        ValueToken::Array(vals) => {
            w.write_char('[')?;
            let mut first = true;
            for val in vals {
                if let ArrayValue::ArrayVal(v) = val {
                    if first {
                        first = false;
                    } else {
                        w.write_char(',')?;
                    }
                    write_json_value_compact(w, v)?;
                }
            }
            w.write_char(']')?;
        }
        ValueToken::String(v) => {
            w.write_char('"')?;
            w.write_str(v)?;
            w.write_char('"')?;
        }
        ValueToken::Number(v) => w.write_str(v)?,
        ValueToken::Bool(v) => {
            if *v {
                w.write_str("true")?;
            } else {
                w.write_str("false")?;
            }
        }
        ValueToken::Null => w.write_str("null")?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ast::parse, scanner::Scanner};

    #[test]
    fn test_format() {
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
        , "is": "a", "v":{"another" :"object",}  },
        } // Trailing comment."#;

        let expected_jsonc = r#"// This is a comment.
// Second line.

// Break, than third.

{
  // Object start.

  "key1": "val1", // Same line comment.
  "k": "v",
  // Next line comment.
  "arr_key": [
    // Array start.

    "val1",
    100, // Before comma

    // True.
    true
  ],

  // And another.
  "key2": {
    // And another one.
    "nested": 100,
    "value": true,
    "third": "this",

    // Weird comment before comma.
    "is": "a",
    "v": { "another": "object" }
  }
} // Trailing comment.
"#;
        let root = parse(input).unwrap();

        let mut jsonc = String::new();
        write_jsonc(&mut jsonc, &root).unwrap();
        assert_eq!(&jsonc, expected_jsonc);

        // Parse and reformat the jsonc output. The reformatted output should
        // match the original output.
        let root2 = parse(&jsonc).unwrap();
        let mut jsonc2 = String::new();
        write_jsonc(&mut jsonc2, &root2).unwrap();
        assert_eq!(&jsonc2, &jsonc);

        let expected_json_compact = r#"{"key1":"val1","k":"v","arr_key":["val1",100,true],"key2":{"nested":100,"value":true,"third":"this","is":"a","v":{"another":"object"}}}"#;
        let mut json_compact = String::new();
        write_json_compact(&mut json_compact, &root).unwrap();
        assert_eq!(&json_compact, expected_json_compact);

        // Parse and reformat the json compact output. The reformatted output
        // should match the original output.
        let root2 = parse(&json_compact).unwrap();
        let mut json_compact2 = String::new();
        write_json_compact(&mut json_compact2, &root2).unwrap();
        assert_eq!(&json_compact2, &json_compact);

        let mut json_compact_iter = String::new();
        write_json_compact_iter(&mut json_compact_iter, Scanner::new(input)).unwrap();
        assert_eq!(&json_compact_iter, expected_json_compact);

        let mut json_compact_iter2 = String::new();
        write_json_compact_iter(&mut json_compact_iter2, Scanner::new(&json_compact_iter)).unwrap();
        assert_eq!(&json_compact_iter2, &json_compact_iter);
    }

    #[test]
    fn test_format_wide_chars_roundtrip() {
        // CJK characters (display width 2 per char) and emoji (display width 2).
        let input = r#"{"cjk": "中文测试", "emoji": "🎉🔥"}"#;
        let root = parse(input).unwrap();

        // Format with default options.
        let mut output = String::new();
        write_jsonc(&mut output, &root).unwrap();

        // Round-trip: parse the formatted output and format again.
        let root2 = parse(&output).unwrap();
        let mut output2 = String::new();
        write_jsonc(&mut output2, &root2).unwrap();
        assert_eq!(output, output2);
    }

    #[test]
    fn test_format_wide_chars_line_breaking() {
        // Wide characters with a narrow line length should trigger line breaks
        // at the correct display width rather than at the scalar count.
        let input = r#"{"a": "中文", "bb": "value"}"#;
        let root = parse(input).unwrap();

        // Use a line_length that is wide enough for one CJK key-value pair
        // but not both, to exercise the can_fit_object decision with wide chars.
        let opts = Options::default()
            .with_line_length(18)
            .with_max_object_pairs_per_line(2);
        let mut output = String::new();
        write_jsonc_opts(&mut output, &root, &opts).unwrap();

        // Round-trip should still succeed.
        let root2 = parse(&output).unwrap();
        let mut output2 = String::new();
        write_jsonc_opts(&mut output2, &root2, &opts).unwrap();
        assert_eq!(output, output2);
    }

    #[test]
    fn test_format_wide_chars_block_comment() {
        // Block comment with wide characters after the last newline.
        let input = r#"{"a": /* wide
中文 */ "value"}"#;
        let root = parse(input).unwrap();

        let mut output = String::new();
        write_jsonc(&mut output, &root).unwrap();

        // Round-trip: parsed output must re-format identically.
        let root2 = parse(&output).unwrap();
        let mut output2 = String::new();
        write_jsonc(&mut output2, &root2).unwrap();
        assert_eq!(output, output2);
    }

    #[test]
    fn test_format_zero_width_chars() {
        // Zero-width space (U+200B) has chars().count() == 1 but width() == 0.
        // U+200B (zero-width space) has width() == 0 but chars().count() == 1.
        let input = "{\"a\": \"a\u{200B}b\"}";
        let root = parse(input).unwrap();

        let mut output = String::new();
        write_jsonc(&mut output, &root).unwrap();

        // Round-trip: parsed output must re-format identically.
        let root2 = parse(&output).unwrap();
        let mut output2 = String::new();
        write_jsonc(&mut output2, &root2).unwrap();
        assert_eq!(output, output2);
    }

    fn format_with_opts(input: &str, opts: &Options) -> String {
        let root = parse(input).unwrap();
        let mut out = String::new();
        write_jsonc_opts(&mut out, &root, opts).unwrap();
        out
    }

    #[test]
    fn test_meta_below_comments() {
        let cases = [
            ("{}\n// below", "{}\n// below\n"),
            ("{} // same\n// below", "{} // same\n// below\n"),
            ("{}\n\n// below\n// second", "{}\n\n// below\n// second\n"),
            (
                "{} // same\n\n/* block\ncomment */",
                "{} // same\n\n/* block\ncomment */\n",
            ),
        ];

        for (input, expected) in cases {
            let out = format_with_opts(input, &Options::default());
            assert_eq!(out, expected, "input: {input:?}");

            // Idempotent round-trip.
            let out2 = format_with_opts(&out, &Options::default());
            assert_eq!(out2, out, "round-trip failed for input: {input:?}");
        }
    }

    #[test]
    fn test_trailing_comments_no_spurious_comma() {
        let obj_input = r#"{
  "a": 1,
  "b": 2
  // trailing comment
}"#;
        let obj_expected = "{\n  \"a\": 1,\n  \"b\": 2\n  // trailing comment\n}\n";
        let out = format_with_opts(obj_input, &Options::default());
        assert_eq!(out, obj_expected);
        assert_eq!(format_with_opts(&out, &Options::default()), out);

        let arr_input = r#"[
  1,
  2
  // trailing comment
]"#;
        let arr_expected = "[\n  1,\n  2\n  // trailing comment\n]\n";
        let out = format_with_opts(arr_input, &Options::default());
        assert_eq!(out, arr_expected);
        assert_eq!(format_with_opts(&out, &Options::default()), out);

        // Trailing blank line + comment inside object/array.
        let obj_blank = "{\n  \"a\": 1,\n\n  // trailing\n}";
        let obj_blank_expected = "{\n  \"a\": 1\n\n  // trailing\n}\n";
        let out = format_with_opts(obj_blank, &Options::default());
        assert_eq!(out, obj_blank_expected);
        assert_eq!(format_with_opts(&out, &Options::default()), out);

        // Comment-only object and array.
        let comment_only_obj = "{\n  // only comment\n}";
        let out = format_with_opts(comment_only_obj, &Options::default());
        assert_eq!(out, "{\n  // only comment\n}\n");
        assert_eq!(format_with_opts(&out, &Options::default()), out);

        let comment_only_arr = "[\n  // only comment\n]";
        let out = format_with_opts(comment_only_arr, &Options::default());
        assert_eq!(out, "[\n  // only comment\n]\n");
        assert_eq!(format_with_opts(&out, &Options::default()), out);
    }

    #[test]
    fn test_with_trailing_commas() {
        let opts = Options::new().with_trailing_commas(true);

        // Multi-line object and array include trailing commas, while single-line
        // nested objects/arrays and empty containers do not.
        let input = r#"{
  "single_obj": {"a": 1},
  "single_arr": [1, 2, 3],
  "empty_obj": {},
  "empty_arr": [],
  "multi_arr": [
    1,
    2
    // trailing comment
  ],
  "multi_obj": {
    "x": 1,
    "y": 2
    // trailing comment
  }
}"#;
        let expected = r#"{
  "single_obj": { "a": 1 },
  "single_arr": [1, 2, 3],
  "empty_obj": {},
  "empty_arr": [],
  "multi_arr": [
    1,
    2,
    // trailing comment
  ],
  "multi_obj": {
    "x": 1,
    "y": 2,
    // trailing comment
  },
}
"#;
        let out = format_with_opts(input, &opts);
        assert_eq!(out, expected);
        assert_eq!(format_with_opts(&out, &opts), out);
    }

    #[test]
    fn test_with_final_newline_false() {
        let opts = Options::new().with_final_newline(false);

        let cases = [
            ("{}", "{}"),
            ("{} // same", "{} // same"),
            ("{}\n// below", "{}\n// below"),
            ("{} // same\n// below", "{} // same\n// below"),
            ("{}\n\n// below", "{}\n\n// below"),
            ("// above\n{}", "// above\n{}"),
        ];

        for (input, expected) in cases {
            let out = format_with_opts(input, &opts);
            assert_eq!(out, expected, "input: {input:?}");
            assert_eq!(format_with_opts(&out, &opts), out);
        }
    }

    #[test]
    fn test_with_line_length_usize_max() {
        let opts = Options::new()
            .with_line_length(usize::MAX)
            .with_max_object_pairs_per_line(2)
            .with_max_array_values_per_line(4);

        let input = r#"{"obj": {"a": 1, "b": 2}, "arr": [1, 2, 3, 4]}"#;
        let expected = "{\n  \"obj\": { \"a\": 1, \"b\": 2 },\n  \"arr\": [1, 2, 3, 4]\n}\n";
        let out = format_with_opts(input, &opts);
        assert_eq!(out, expected);
        assert_eq!(format_with_opts(&out, &opts), out);
    }

    #[test]
    fn test_options_customization() {
        assert_eq!(Options::new(), Options::default());
        assert_ne!(Options::new(), Options::new().with_indent("\t"));
        assert_ne!(Options::new(), Options::new().with_trailing_commas(true));
        assert_ne!(Options::new(), Options::new().with_final_newline(false));

        let input = r#"{"obj": {"a": 1, "b": 2}, "arr": [1, 2, 3]}"#;

        // Custom indent (4 spaces).
        let opts_indent = Options::new().with_indent("    ");
        let out_indent = format_with_opts(input, &opts_indent);
        assert_eq!(
            out_indent,
            "{\n    \"obj\": {\n        \"a\": 1,\n        \"b\": 2\n    },\n    \"arr\": [1, 2, 3]\n}\n"
        );

        // max_object_pairs_per_line = 2 allows inner object on one line;
        // max_array_values_per_line = 2 forces 3-element array onto multiple lines.
        let opts_limits = Options::new()
            .with_max_object_pairs_per_line(2)
            .with_max_array_values_per_line(2);
        let out_limits = format_with_opts(input, &opts_limits);
        assert_eq!(
            out_limits,
            "{\n  \"obj\": { \"a\": 1, \"b\": 2 },\n  \"arr\": [\n    1,\n    2,\n    3\n  ]\n}\n"
        );
    }

    #[test]
    fn test_display_width_matches_unicode_width() {
        for b in 0u8..=127u8 {
            let buf = [b];
            let s = std::str::from_utf8(&buf).unwrap();
            assert_eq!(
                display_width(s),
                s.width(),
                "mismatch for ASCII byte 0x{b:02X}"
            );
        }
        for s in [
            "",
            "hello world",
            "a\tb\nc",
            "中文测试",
            "a\u{200B}b",
            "🎉🔥",
        ] {
            assert_eq!(display_width(s), s.width(), "mismatch for {s:?}");
        }
    }
}
