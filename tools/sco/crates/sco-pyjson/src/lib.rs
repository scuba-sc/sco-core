// SPDX-License-Identifier: GPL-3.0-only
//! JSON values, diagnostics, and wire spellings used by the discovery server.

#![forbid(unsafe_code)]

use std::fmt::{self, Write as _};
use std::str::{self, Utf8Error};

pub use serde_json::{Map, Number, Value};

/// Maximum number of simultaneously open arrays and objects.
pub const MAX_DEPTH: usize = 100;

const STAND_IN_START: u32 = 0x10f800;
const MAX_INTEGER_DIGITS: usize = 4_300;

/// Whether `c` represents an unpaired UTF-16 unit from a JSON escape.
pub fn is_surrogate_stand_in(c: char) -> bool {
    u32::from(c) >= STAND_IN_START
}

/// Whether the represented Python string would fail strict UTF-8 encoding.
pub fn has_surrogate_stand_in(s: &str) -> bool {
    // Only UTF-8 sequences starting with F4 can encode this range.
    s.as_bytes().contains(&0xf4) && s.chars().any(is_surrogate_stand_in)
}

fn python_ord(c: char) -> u32 {
    if is_surrogate_stand_in(c) {
        0xd800 + (u32::from(c) - STAND_IN_START)
    } else {
        u32::from(c)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadErrorKind {
    InvalidUtf8,
    Syntax,
    DuplicateKey,
    NonFinite,
    IntegerDigits,
    Depth,
    ReservedCodePoint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadError {
    pub kind: LoadErrorKind,
    pub message: String,
}

impl LoadError {
    /// The Python exception class to report alongside this error's message.
    pub fn python_class(&self) -> &'static str {
        match self.kind {
            LoadErrorKind::Syntax => "JSONDecodeError",
            LoadErrorKind::InvalidUtf8 => "UnicodeDecodeError",
            LoadErrorKind::Depth => "RecursionError",
            LoadErrorKind::DuplicateKey
            | LoadErrorKind::NonFinite
            | LoadErrorKind::ReservedCodePoint
            | LoadErrorKind::IntegerDigits => "ValueError",
        }
    }

    fn new(kind: LoadErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    fn reserved_code_point() -> Self {
        Self::new(
            LoadErrorKind::ReservedCodePoint,
            "JSON input contains a code point reserved for an unpaired surrogate.",
        )
    }
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for LoadError {}

fn invalid_utf8(bytes: &[u8], error: Utf8Error) -> LoadError {
    let start = error.valid_up_to();
    let byte = bytes[start];
    let (len, reason) = match error.error_len() {
        None => (bytes.len() - start, "unexpected end of data"),
        Some(len) if (0xc2..=0xf4).contains(&byte) => (len, "invalid continuation byte"),
        Some(len) => (len, "invalid start byte"),
    };
    let message = if len == 1 {
        format!("'utf-8' codec can't decode byte 0x{byte:02x} in position {start}: {reason}")
    } else {
        let end = start + len - 1;
        format!("'utf-8' codec can't decode bytes in position {start}-{end}: {reason}")
    };
    LoadError::new(LoadErrorKind::InvalidUtf8, message)
}

/// Decode one strict UTF-8 JSON document in object insertion order.
///
/// Integer tokens may have at most 4,300 digits, excluding the sign. Accepted
/// integers outside the i64/u64 ranges become floats; overflow saturates to
/// the largest finite magnitude. Duplicate keys and non-finite constants are errors.
/// Unpaired surrogate escapes use one stand-in scalar each. The same scalars
/// supplied as real Unicode characters in the input are refused.
pub fn loads(bytes: &[u8]) -> Result<Value, LoadError> {
    let text = str::from_utf8(bytes).map_err(|error| invalid_utf8(bytes, error))?;
    let mut parser = Parser { text, pos: 0 };
    if text.starts_with('\u{feff}') {
        return Err(parser.syntax("Unexpected UTF-8 BOM (decode using utf-8-sig)", 0));
    }
    if has_surrogate_stand_in(text) {
        return Err(LoadError::reserved_code_point());
    }
    parser.whitespace();
    let value = parser.value(0)?;
    parser.whitespace();
    if parser.pos != text.len() {
        return Err(parser.syntax("Extra data", parser.pos));
    }
    Ok(value)
}

struct Parser<'a> {
    text: &'a str,
    pos: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }

    fn take(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn take_word(&mut self, word: &str) -> bool {
        if self.text[self.pos..].starts_with(word) {
            self.pos += word.len();
            true
        } else {
            false
        }
    }

    fn whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn syntax(&self, message: &str, at: usize) -> LoadError {
        // The scanner uses byte offsets. JSONDecodeError counts Unicode code points;
        // a bare carriage return does not start a new line.
        let prefix = &self.text[..at];
        let mut line = 1usize;
        let mut column = 1usize;
        let mut position = 0usize;
        for ch in prefix.chars() {
            position += 1;
            if ch == '\n' {
                line += 1;
                column = 1;
            } else {
                column += 1;
            }
        }
        LoadError::new(
            LoadErrorKind::Syntax,
            format!("{message}: line {line} column {column} (char {position})"),
        )
    }

    fn nonfinite_constant(&self) -> bool {
        let tail = &self.text[self.pos..];
        tail.starts_with("NaN") || tail.starts_with("Infinity") || tail.starts_with("-Infinity")
    }

    fn value(&mut self, depth: usize) -> Result<Value, LoadError> {
        match self.peek() {
            Some(b'[' | b'{') if depth == MAX_DEPTH => Err(LoadError::new(
                LoadErrorKind::Depth,
                format!("JSON containers cannot be nested more than {MAX_DEPTH} levels deep."),
            )),
            Some(b'[') => self.array(depth + 1),
            Some(b'{') => self.object(depth + 1),
            Some(b'"') => self.string().map(Value::String),
            Some(b'n') if self.take_word("null") => Ok(Value::Null),
            Some(b't') if self.take_word("true") => Ok(Value::Bool(true)),
            Some(b'f') if self.take_word("false") => Ok(Value::Bool(false)),
            Some(b'N' | b'I' | b'-') if self.nonfinite_constant() => Err(LoadError::new(
                LoadErrorKind::NonFinite,
                "Non-finite JSON number",
            )),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(self.syntax("Expecting value", self.pos)),
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value, LoadError> {
        self.pos += 1;
        self.whitespace();
        let mut items = Vec::new();
        if !self.take(b']') {
            loop {
                items.push(self.value(depth)?);
                if !self.more_items(b']')? {
                    break;
                }
            }
        }
        Ok(Value::Array(items))
    }

    fn object(&mut self, depth: usize) -> Result<Value, LoadError> {
        self.pos += 1;
        self.whitespace();
        let mut fields = Map::new();
        let mut duplicate = false;
        if !self.take(b'}') {
            loop {
                if self.peek() != Some(b'"') {
                    let message = "Expecting property name enclosed in double quotes";
                    return Err(self.syntax(message, self.pos));
                }
                let key = self.string()?;
                self.whitespace();
                if !self.take(b':') {
                    return Err(self.syntax("Expecting ':' delimiter", self.pos));
                }
                self.whitespace();
                let value = self.value(depth)?;
                // Python calls its object_pairs_hook only after the object closes.
                duplicate = duplicate || fields.insert(key, value).is_some();
                if !self.more_items(b'}')? {
                    break;
                }
            }
        }
        if duplicate {
            return Err(LoadError::new(
                LoadErrorKind::DuplicateKey,
                "Duplicate JSON object key",
            ));
        }
        Ok(Value::Object(fields))
    }

    fn more_items(&mut self, close: u8) -> Result<bool, LoadError> {
        self.whitespace();
        if self.take(close) {
            return Ok(false);
        }
        let comma = self.pos;
        if !self.take(b',') {
            return Err(self.syntax("Expecting ',' delimiter", comma));
        }
        self.whitespace();
        if self.peek() == Some(close) {
            let message = if close == b']' {
                "Illegal trailing comma before end of array"
            } else {
                "Illegal trailing comma before end of object"
            };
            return Err(self.syntax(message, comma));
        }
        Ok(true)
    }

    fn string(&mut self) -> Result<String, LoadError> {
        let opening = self.pos;
        self.pos += 1;
        let mut result = String::new();
        loop {
            // An ASCII quote, backslash or control cannot occur inside a UTF-8 sequence.
            let start = self.pos;
            let stop = self.text.as_bytes()[start..]
                .iter()
                .position(|&b| b < 0x20 || b == b'"' || b == b'\\');
            let Some(len) = stop else {
                return Err(self.syntax("Unterminated string starting at", opening));
            };
            self.pos += len;
            result.push_str(&self.text[start..self.pos]);
            match self.text.as_bytes()[self.pos] {
                b'"' => {
                    self.pos += 1;
                    return Ok(result);
                }
                b'\\' => result.push(self.escape(opening)?),
                _ => return Err(self.syntax("Invalid control character at", self.pos)),
            }
        }
    }

    fn escape(&mut self, opening: usize) -> Result<char, LoadError> {
        let slash = self.pos;
        self.pos += 1;
        let Some(byte) = self.peek() else {
            return Err(self.syntax("Unterminated string starting at", opening));
        };
        self.pos += 1;
        match byte {
            b'"' | b'\\' | b'/' => Ok(char::from(byte)),
            b'b' => Ok('\x08'),
            b'f' => Ok('\x0c'),
            b'n' => Ok('\n'),
            b'r' => Ok('\r'),
            b't' => Ok('\t'),
            b'u' => self.unicode_escape(),
            _ => Err(self.syntax("Invalid \\escape", slash)),
        }
    }

    fn unicode_escape(&mut self) -> Result<char, LoadError> {
        let unit = self.hex_quad()?;
        let mut scalar = unit;
        if (0xd800..=0xdfff).contains(&unit) {
            scalar = STAND_IN_START + (unit - 0xd800);
            let after_first = self.pos;
            if unit < 0xdc00 && self.take_word("\\u") {
                let low = self.hex_quad()?;
                if (0xdc00..=0xdfff).contains(&low) {
                    scalar = 0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00);
                    if scalar >= STAND_IN_START {
                        return Err(LoadError::reserved_code_point());
                    }
                } else {
                    // Not a pair. The next unit may start a pair of its own.
                    self.pos = after_first;
                }
            }
        }
        // A non-surrogate BMP unit, matched pair or reserved stand-in is a scalar.
        Ok(char::from_u32(scalar).expect("validated Unicode scalar"))
    }

    fn hex_quad(&mut self) -> Result<u32, LoadError> {
        let invalid = || self.syntax("Invalid \\uXXXX escape", self.pos - 1);
        let remaining = &self.text.as_bytes()[self.pos..];
        // CPython requires a character *after* the four hex digits as well.
        if remaining.len() <= 4 {
            return Err(invalid());
        }
        let mut unit = 0;
        for &byte in &remaining[..4] {
            let digit = match byte {
                b'0'..=b'9' => byte - b'0',
                b'a'..=b'f' => byte - b'a' + 10,
                b'A'..=b'F' => byte - b'A' + 10,
                _ => return Err(invalid()),
            };
            unit = (unit << 4) | u32::from(digit);
        }
        self.pos += 4;
        Ok(unit)
    }

    fn digits(&mut self) {
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
    }

    fn number(&mut self) -> Result<Value, LoadError> {
        let start = self.pos;
        let negative = self.take(b'-');
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => self.digits(),
            _ => return Err(self.syntax("Expecting value", start)),
        }
        let integer_end = self.pos;
        if matches!(&self.text.as_bytes()[self.pos..], [b'.', b'0'..=b'9', ..]) {
            self.pos += 1;
            self.digits();
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let exponent = self.pos;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let digits = self.pos;
            self.digits();
            if self.pos == digits {
                self.pos = exponent;
            }
        }
        let token = &self.text[start..self.pos];
        if self.pos == integer_end {
            let digits = token.len() - usize::from(negative);
            if digits > MAX_INTEGER_DIGITS {
                return Err(LoadError::new(
                    LoadErrorKind::IntegerDigits,
                    format!(
                        "Exceeds the limit ({MAX_INTEGER_DIGITS} digits) for integer string \
                         conversion: value has {digits} digits; use sys.set_int_max_str_digits() \
                         to increase the limit"
                    ),
                ));
            }
            if negative {
                if let Ok(integer) = token.parse::<i64>() {
                    return Ok(Value::Number(integer.into()));
                }
            } else if let Ok(integer) = token.parse::<u64>() {
                return Ok(Value::Number(integer.into()));
            }
        }
        // The scanner accepted a nonempty decimal token, not a named constant.
        let float = token.parse::<f64>().expect("validated decimal token");
        // Saturation makes overflow finite; a decimal token cannot produce NaN.
        let number = Number::from_f64(float.clamp(-f64::MAX, f64::MAX)).expect("finite number");
        Ok(Value::Number(number))
    }
}

/// Compact ASCII JSON in the object's insertion order.
pub fn dumps(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value, false, 0);
    out
}

/// Key-sorted ASCII JSON with two-space indentation and no trailing newline.
pub fn dumps_sorted_indent2(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value, true, 0);
    out
}

fn append_fmt(out: &mut String, args: fmt::Arguments<'_>) {
    // Number, hex and exponent formatting all write to an infallible String sink.
    out.write_fmt(args)
        .expect("writing to a String cannot fail");
}

fn write_string(out: &mut String, text: &str) {
    out.push('"');
    let mut plain = 0;
    for (pos, ch) in text.char_indices() {
        if (' '..='~').contains(&ch) && ch != '"' && ch != '\\' {
            continue;
        }
        out.push_str(&text[plain..pos]);
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if is_surrogate_stand_in(c) => {
                let unit = python_ord(c);
                append_fmt(out, format_args!("\\u{unit:04x}"));
            }
            _ => {
                for &unit in ch.encode_utf16(&mut [0; 2]).iter() {
                    append_fmt(out, format_args!("\\u{unit:04x}"));
                }
            }
        }
        plain = pos + ch.len_utf8();
    }
    out.push_str(&text[plain..]);
    out.push('"');
}

fn newline(out: &mut String, pretty: bool, depth: usize) {
    if pretty {
        out.push('\n');
        for _ in 0..depth {
            out.push_str("  ");
        }
    }
}

fn item_prefix(out: &mut String, index: usize, pretty: bool, depth: usize) {
    if index != 0 {
        out.push(',');
    }
    newline(out, pretty, depth);
}

fn write_members<'a>(
    out: &mut String,
    entries: impl Iterator<Item = (&'a String, &'a Value)>,
    pretty: bool,
    depth: usize,
) {
    for (i, (key, value)) in entries.enumerate() {
        item_prefix(out, i, pretty, depth);
        write_string(out, key);
        out.push_str(if pretty { ": " } else { ":" });
        write_value(out, value, pretty, depth);
    }
}

fn write_value(out: &mut String, value: &Value, pretty: bool, depth: usize) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::String(s) => write_string(out, s),
        Value::Number(n) => write_number(out, n),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                item_prefix(out, i, pretty, depth + 1);
                write_value(out, item, pretty, depth + 1);
            }
            if !items.is_empty() {
                newline(out, pretty, depth);
            }
            out.push(']');
        }
        Value::Object(fields) => {
            out.push('{');
            if pretty && fields.len() > 1 {
                let mut entries: Vec<_> = fields.iter().collect();
                if entries.iter().any(|(key, _)| has_surrogate_stand_in(key)) {
                    entries.sort_unstable_by(|(a, _), (b, _)| {
                        a.chars().map(python_ord).cmp(b.chars().map(python_ord))
                    });
                } else {
                    // Without stand-ins, UTF-8 byte order is Python code-point order.
                    entries.sort_unstable_by_key(|(key, _)| *key);
                }
                write_members(out, entries.into_iter(), pretty, depth + 1);
            } else {
                write_members(out, fields.iter(), pretty, depth + 1);
            }
            if !fields.is_empty() {
                newline(out, pretty, depth);
            }
            out.push('}');
        }
    }
}

/// Python's `repr(float)`, including the signed zero and infinity spellings.
pub fn float_repr(f: f64) -> String {
    match Number::from_f64(f) {
        Some(number) => {
            let mut out = String::new();
            write_number(&mut out, &number);
            out
        }
        None if f.is_nan() => "nan".into(),
        None if f.is_sign_negative() => "-inf".into(),
        None => "inf".into(),
    }
}

fn write_number(out: &mut String, number: &Number) {
    let start = out.len();
    // Number's Display supplies the shortest correctly rounded decimal digits.
    // Rust's native float Display makes a different choice at some decimal ties.
    append_fmt(out, format_args!("{number}"));
    if number.is_f64() {
        let unsigned = start + usize::from(out.as_bytes()[start] == b'-');
        python_float_notation(out, unsigned);
    }
}

fn python_float_notation(out: &mut String, start: usize) {
    let raw = &out[start..];
    let (mantissa, suffix) = raw.split_once('e').unwrap_or((raw, ""));
    let dot = mantissa.find('.').unwrap_or(mantissa.len());
    let Some(first) = mantissa.bytes().position(|b| matches!(b, b'1'..=b'9')) else {
        out.truncate(start);
        out.push_str("0.0");
        return;
    };
    let exponent = if suffix.is_empty() {
        dot as i32 - first as i32 - i32::from(first < dot)
    } else {
        // A scientific JSON number has an ASCII decimal exponent in the f64 range.
        suffix.parse::<i32>().expect("valid float exponent")
    };
    let scientific = !(-4..16).contains(&exponent);
    if !scientific && suffix.is_empty() {
        if dot == mantissa.len() {
            out.push_str(".0");
        }
        return;
    }
    let end = start + mantissa.len();
    if scientific && !suffix.is_empty() {
        // A normalized scientific mantissa is already right; only the suffix can differ.
        if matches!(suffix.as_bytes(), [b'+' | b'-', _, _, ..]) {
            return;
        }
        out.truncate(end);
    } else {
        // Switch notation in place, keeping the sign and the exact significant digits.
        let has_dot = dot != mantissa.len();
        out.truncate(end);
        if has_dot {
            out.remove(start + dot);
        }
        let leading = first - usize::from(first > dot);
        out.replace_range(start..start + leading, "");
        out.truncate(out.trim_end_matches('0').len());
        if scientific {
            if out.len() > start + 1 {
                out.insert(start + 1, '.');
            }
        } else if exponent < 0 {
            out.insert_str(start, &"0.000"[..(1 - exponent) as usize]);
        } else {
            let point = start + 1 + exponent as usize;
            if point < out.len() {
                out.insert(point, '.');
            } else {
                out.extend(std::iter::repeat_n('0', point - out.len()));
                out.push_str(".0");
            }
        }
    }
    if scientific {
        append_fmt(out, format_args!("e{exponent:+03}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_error(input: &[u8], kind: LoadErrorKind, message: &str) {
        let Err(error) = loads(input) else {
            panic!("accepted invalid document: {input:?}");
        };
        assert_eq!(error.kind, kind, "{input:?}");
        assert_eq!(error.message, message, "{input:?}");
        assert_eq!(error.to_string(), message);
    }

    #[test]
    fn loader_failures_report_the_python_exception_class() {
        let deep = "[".repeat(MAX_DEPTH + 1);
        let integer = "1".repeat(4301);
        let cases: &[(&[u8], &str)] = &[
            (b"[", "JSONDecodeError"),
            (b"\xff", "UnicodeDecodeError"),
            (deep.as_bytes(), "RecursionError"),
            (br#"{"a":1,"a":2}"#, "ValueError"),
            (b"NaN", "ValueError"),
            (br#""\udbfe\udc00""#, "ValueError"),
            (integer.as_bytes(), "ValueError"),
        ];
        for &(input, class) in cases {
            let Err(error) = loads(input) else {
                panic!("expected {class}");
            };
            assert_eq!(error.python_class(), class);
        }
    }

    #[test]
    fn nested_documents_keep_order_and_pretty_print_recursively() -> Result<(), LoadError> {
        let compact = concat!(
            r#"{"z":[{"b":false,"a":null},[],{}],"a":{"value":true},"#,
            r#""items":[1,-3,1.0]}"#,
        );
        let pretty = r#"{
  "a": {
    "value": true
  },
  "items": [
    1,
    -3,
    1.0
  ],
  "z": [
    {
      "a": null,
      "b": false
    },
    [],
    {}
  ]
}"#;
        let document = format!(" \t\n{compact}\r\n");
        let value = loads(document.as_bytes())?;
        assert_eq!(dumps_sorted_indent2(&value), pretty);
        assert_eq!(dumps(&value), compact);
        assert_eq!(loads(dumps(&value).as_bytes())?, value);
        assert_eq!(dumps_sorted_indent2(&loads(pretty.as_bytes())?), pretty);
        Ok(())
    }

    #[test]
    fn sorted_keys_use_code_points_not_utf16_or_escaped_spelling() -> Result<(), LoadError> {
        let text = concat!(
            "{\"𐀀\": \"raw é𐀀\", \"\u{e000}\": [], ",
            "\"\x7f\": {}, \"a\": {\"z\": 0, \"a\": 1}}",
        );
        let value = loads(text.as_bytes())?;
        let compact = concat!(
            r#"{"\ud800\udc00":"raw \u00e9\ud800\udc00","\ue000":[],"#,
            r#""\u007f":{},"a":{"z":0,"a":1}}"#,
        );
        let pretty = r#"{
  "a": {
    "a": 1,
    "z": 0
  },
  "\u007f": {},
  "\ue000": [],
  "\ud800\udc00": "raw \u00e9\ud800\udc00"
}"#;
        assert_eq!(dumps_sorted_indent2(&value), pretty);
        assert_eq!(dumps(&value), compact);
        Ok(())
    }

    #[test]
    fn strings_decode_and_reencode_every_escape_class() -> Result<(), LoadError> {
        let input = br#""\"\\\/\b\f\n\r\t\u0000\u001f\u007F\u00E9\uD83D\uDE00\uD800\uDC00""#;
        let expected = r#""\"\\/\b\f\n\r\t\u0000\u001f\u007f\u00e9\ud83d\ude00\ud800\udc00""#;
        let value = loads(input)?;
        let decoded = "\"\\/\x08\x0c\n\r\t\0\x1f\x7fé😀𐀀";
        assert_eq!(value, Value::String(decoded.into()));
        assert_eq!(dumps(&value), expected);
        assert_eq!(loads(expected.as_bytes())?, value);

        let controls = Value::String((0u8..32).chain([127]).map(char::from).collect());
        let escaped = concat!(
            r#""\u0000\u0001\u0002\u0003\u0004\u0005\u0006\u0007\b\t\n\u000b\f\r"#,
            r"\u000e\u000f\u0010\u0011\u0012\u0013\u0014\u0015\u0016\u0017",
            r#"\u0018\u0019\u001a\u001b\u001c\u001d\u001e\u001f\u007f""#,
        );
        assert_eq!(dumps(&controls), escaped);
        assert_eq!(loads(escaped.as_bytes())?, controls);
        Ok(())
    }

    #[test]
    fn number_tokens_keep_type_precision_and_python_spelling() -> Result<(), LoadError> {
        let cases = [
            ("-0", "0", false),
            ("-9223372036854775808", "-9223372036854775808", false),
            ("18446744073709551615", "18446744073709551615", false),
            ("-9223372036854775809", "-9.223372036854776e+18", true),
            ("18446744073709551616", "1.8446744073709552e+19", true),
            ("123456789012345678901", "1.2345678901234568e+20", true),
            ("-0.0", "-0.0", true),
            ("-0e9", "-0.0", true),
            ("-1e-400", "-0.0", true),
            ("1E2", "100.0", true),
            ("1.0", "1.0", true),
            ("1e22", "1e+22", true),
            ("1e16", "1e+16", true),
            ("1e15", "1000000000000000.0", true),
            ("0.0001", "0.0001", true),
            ("0.00009999999999999999", "9.999999999999999e-05", true),
            ("1.5e-5", "1.5e-05", true),
            ("5e-324", "5e-324", true),
            ("2.4703282292062327e-324", "0.0", true),
            ("2.4703282292062328e-324", "5e-324", true),
            ("0.1", "0.1", true),
            (
                "1.00000000000000011102230246251565404236316680908203125",
                "1.0",
                true,
            ),
            (
                "1.00000000000000011102230246251565404236316680908203126",
                "1.0000000000000002",
                true,
            ),
            ("1e400", "1.7976931348623157e+308", true),
            ("-1e400", "-1.7976931348623157e+308", true),
        ];
        for (input, expected, float) in cases {
            let value = loads(input.as_bytes())?;
            assert_eq!(value.is_f64(), float, "{input}");
            assert_eq!(dumps(&value), expected, "{input}");
            assert_eq!(dumps(&loads(expected.as_bytes())?), expected);
        }
        Ok(())
    }

    #[test]
    fn integer_digit_limit_counts_digits_not_signs_and_exempts_floats() -> Result<(), LoadError> {
        let digits = "1".repeat(4300);
        let message = concat!(
            "Exceeds the limit (4300 digits) for integer string conversion: value has 4301 digits; ",
            "use sys.set_int_max_str_digits() to increase the limit",
        );
        for (sign, saturated, scaled) in [
            ("", "1.7976931348623157e+308", "1.1111111111111112"),
            ("-", "-1.7976931348623157e+308", "-1.1111111111111112"),
        ] {
            let mut token = format!("{sign}{digits}");
            assert_eq!(dumps(&loads(token.as_bytes())?), saturated);
            token.push('1');
            assert_error(token.as_bytes(), LoadErrorKind::IntegerDigits, message);
            for (suffix, expected) in [(".0", saturated), ("e-4300", scaled)] {
                let float = format!("{token}{suffix}");
                assert_eq!(dumps(&loads(float.as_bytes())?), expected);
            }
        }
        Ok(())
    }

    #[test]
    fn float_repr_uses_shortest_nearest_digits_and_python_exponents() {
        for (bits, expected) in [
            (0x430c_6bf5_2634_0002, "1000000000000000.2"),
            (0x408a_466b_19b9_323b, "840.8022951572851"),
            (0x3e80_0000_0000_0000, "1.1920928955078125e-07"),
            (0x3cb0_0000_0000_0000, "2.220446049250313e-16"),
            (0x3eb0_c6f7_a0b5_ed8d, "1e-06"),
            (0x4345_eddb_25e0_4800, "1.2345e+16"),
            (0x44b5_2d02_c7e1_4af6, "1e+23"),
            (0x0010_0000_0000_0000, "2.2250738585072014e-308"),
            (0x7fef_ffff_ffff_ffff, "1.7976931348623157e+308"),
            (0x8000_0000_0000_0000, "-0.0"),
        ] {
            assert_eq!(float_repr(f64::from_bits(bits)), expected, "{bits:x}");
        }
        assert_eq!(float_repr(f64::NAN), "nan");
        assert_eq!(float_repr(f64::INFINITY), "inf");
        assert_eq!(float_repr(f64::NEG_INFINITY), "-inf");
    }

    #[test]
    fn syntax_errors_match_python_messages_and_code_point_positions() {
        let property_name = "Expecting property name enclosed in double quotes";
        let object_comma = "Illegal trailing comma before end of object";
        let array_comma = "Illegal trailing comma before end of array";
        let cases = [
            ("", "Expecting value", 1, 1, 0),
            ("\t\n \r", "Expecting value", 2, 3, 4),
            ("\x0cnull", "Expecting value", 1, 1, 0),
            ("\x0bnull", "Expecting value", 1, 1, 0),
            (" \u{feff}null", "Expecting value", 1, 2, 1),
            ("[tru]", "Expecting value", 1, 2, 1),
            ("-.1", "Expecting value", 1, 1, 0),
            ("+Infinity", "Expecting value", 1, 1, 0),
            ("-NaN", "Expecting value", 1, 1, 0),
            ("01", "Extra data", 1, 2, 1),
            ("-01", "Extra data", 1, 3, 2),
            ("1.", "Extra data", 1, 2, 1),
            ("1e+", "Extra data", 1, 2, 1),
            ("1 2", "Extra data", 1, 3, 2),
            ("true\u{85}", "Extra data", 1, 5, 4),
            (" \"é𐀀\" x", "Extra data", 1, 7, 6),
            ("[1e-]", "Expecting ',' delimiter", 1, 3, 2),
            ("[1\r2]", "Expecting ',' delimiter", 1, 4, 3),
            ("[1\r\n2]", "Expecting ',' delimiter", 2, 1, 4),
            (" [\"é𐀀\",\n \"é\"x]", "Expecting ',' delimiter", 2, 5, 12),
            ("{", property_name, 1, 2, 1),
            (r#"{"a"}"#, "Expecting ':' delimiter", 1, 5, 4),
            (r#"{"a" :"#, "Expecting value", 1, 7, 6),
            (r#"{"a":1,}"#, object_comma, 1, 7, 6),
            ("[false,\n]", array_comma, 1, 7, 6),
            ("[1,", "Expecting value", 1, 4, 3),
            ("\"x", "Unterminated string starting at", 1, 1, 0),
            ("\"x\\", "Unterminated string starting at", 1, 1, 0),
            ("\"a\0b\"", "Invalid control character at", 1, 3, 2),
            ("\"a\nb\"", "Invalid control character at", 1, 3, 2),
            (r#""é\q""#, "Invalid \\escape", 1, 3, 2),
            (r#""\u12X4""#, "Invalid \\uXXXX escape", 1, 3, 2),
            (r#""\u1234"#, "Invalid \\uXXXX escape", 1, 3, 2),
            (r#""\uD800\uDC00"#, "Invalid \\uXXXX escape", 1, 9, 8),
        ];
        for (text, reason, line, column, pos) in cases {
            let expected = format!("{reason}: line {line} column {column} (char {pos})");
            assert_error(text.as_bytes(), LoadErrorKind::Syntax, &expected);
        }
        assert_error(
            b"\xef\xbb\xbfnull",
            LoadErrorKind::Syntax,
            "Unexpected UTF-8 BOM (decode using utf-8-sig): line 1 column 1 (char 0)",
        );
    }

    #[test]
    fn strict_utf8_errors_match_python_byte_spans_and_reasons() {
        let start = "invalid start byte";
        let continuation = "invalid continuation byte";
        let eof = "unexpected end of data";
        let cases: &[(&[u8], &str, &str)] = &[
            (b"\xff", "byte 0xff in position 0", start),
            (b"\xc0\xaf", "byte 0xc0 in position 0", start),
            (b"\xe2(\xa1", "byte 0xe2 in position 0", continuation),
            (b"\xe2\x82(", "bytes in position 0-1", continuation),
            (b"\xf0\x9f\x92(", "bytes in position 0-2", continuation),
            (b"\xed\xa0", "byte 0xed in position 0", continuation),
            (b"\xf4\x90\x80\x80", "byte 0xf4 in position 0", continuation),
            (b"\xf0\x9f\x92", "bytes in position 0-2", eof),
            (b"\xe2\x82", "bytes in position 0-1", eof),
            (b"\"ok\"\xef", "byte 0xef in position 4", eof),
            (b"\xf0\x90\x80\x80\xff", "byte 0xff in position 4", start),
        ];
        for &(input, span, reason) in cases {
            let message = format!("'utf-8' codec can't decode {span}: {reason}");
            assert_error(input, LoadErrorKind::InvalidUtf8, &message);
        }
    }

    #[test]
    fn constant_and_object_hooks_have_python_error_precedence() {
        for text in [
            "NaN",
            "Infinity",
            "-Infinity",
            "Infinityx",
            r#"{"a":1,"a":1,"b":NaN}"#,
        ] {
            assert_error(
                text.as_bytes(),
                LoadErrorKind::NonFinite,
                "Non-finite JSON number",
            );
        }
        for text in [
            r#"{"a":1,"\u0061":2}"#,
            r#"{"\uD800":1,"\ud800":2}"#,
            r#"{"𐀀":1,"\ud800\udc00":2}"#,
            r#"{"a":1,"a":2}x"#,
        ] {
            assert_error(
                text.as_bytes(),
                LoadErrorKind::DuplicateKey,
                "Duplicate JSON object key",
            );
        }
        assert_error(
            br#"{"a":1,"a":2 x}"#,
            LoadErrorKind::Syntax,
            "Expecting ',' delimiter: line 1 column 14 (char 13)",
        );
    }

    #[test]
    fn surrogate_escapes_round_trip_with_python_spelling() -> Result<(), LoadError> {
        let cases = [
            (r#""\ud800""#, "\u{10f800}", r#""\ud800""#),
            (
                r#""\udc00\ud800""#,
                "\u{10fc00}\u{10f800}",
                r#""\udc00\ud800""#,
            ),
            (r#""a\ud83dz""#, "a\u{10f83d}z", r#""a\ud83dz""#),
            (r#""\ud83d\u0041""#, "\u{10f83d}A", r#""\ud83dA""#),
            (r#""\ud83d\ude00""#, "😀", r#""\ud83d\ude00""#),
            (r#""\udfff""#, "\u{10ffff}", r#""\udfff""#),
            (
                r#""\ud800\ud83d\ude00""#,
                "\u{10f800}😀",
                r#""\ud800\ud83d\ude00""#,
            ),
        ];
        for (input, decoded, encoded) in cases {
            let value = loads(input.as_bytes())?;
            assert_eq!(value.as_str(), Some(decoded));
            assert_eq!(dumps(&value), encoded);
            assert_eq!(dumps_sorted_indent2(&value), encoded);
            assert_eq!(loads(encoded.as_bytes())?, value);
        }
        assert!(is_surrogate_stand_in('\u{10f800}'));
        assert!(is_surrogate_stand_in('\u{10ffff}'));
        assert!(has_surrogate_stand_in("a\u{10f83d}z"));
        assert!(!has_surrogate_stand_in("\u{10f7ff}😀"));
        Ok(())
    }

    #[test]
    fn pretty_sorts_unpaired_surrogate_keys_by_their_python_ordinals() -> Result<(), LoadError> {
        let input = r#"{"\ue000":2,"\ud800":1,"\udfff":4,"\ud7ff":0,"\ud83d\ude00":3}"#;
        let expected = r#"{
  "\ud7ff": 0,
  "\ud800": 1,
  "\udfff": 4,
  "\ue000": 2,
  "\ud83d\ude00": 3
}"#;
        let value = loads(input.as_bytes())?;
        assert_eq!(dumps_sorted_indent2(&value), expected);
        assert_eq!(dumps(&value), input);
        Ok(())
    }

    #[test]
    fn real_reserved_code_points_cannot_collide_with_stand_ins() -> Result<(), LoadError> {
        let message = "JSON input contains a code point reserved for an unpaired surrogate.";
        for input in [
            "\"\u{10f800}\"",
            r#""\udbfe\udc00""#,
            "\"\u{10ffff}\"",
            r#""\udbff\udfff""#,
        ] {
            assert_error(input.as_bytes(), LoadErrorKind::ReservedCodePoint, message);
        }
        assert!(!is_surrogate_stand_in('\u{10f7ff}'));
        for input in ["\"\u{10f7ff}\"", r#""\udbfd\udfff""#] {
            let value = loads(input.as_bytes())?;
            assert_eq!(value.as_str(), Some("\u{10f7ff}"));
            assert_eq!(dumps(&value), r#""\udbfd\udfff""#);
        }
        Ok(())
    }

    #[test]
    fn depth_counts_containers_including_empty_leaves() -> Result<(), LoadError> {
        for (open, close) in [("[", "]"), (r#"{"x":"#, "}")] {
            let prefix = open.repeat(MAX_DEPTH);
            let suffix = close.repeat(MAX_DEPTH);
            let allowed = format!("{prefix}0{suffix}");
            assert_eq!(dumps(&loads(allowed.as_bytes())?), allowed);
            for leaf in ["[]", "{}"] {
                let too_deep = format!("{prefix}{leaf}{suffix}");
                assert_error(
                    too_deep.as_bytes(),
                    LoadErrorKind::Depth,
                    "JSON containers cannot be nested more than 100 levels deep.",
                );
            }
        }
        Ok(())
    }
}
