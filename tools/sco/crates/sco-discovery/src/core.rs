// SPDX-License-Identifier: GPL-3.0-only
//! Python text, argument, paging and filesystem rules shared by discovery tools.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use caseless::Caseless;
use regex::Regex;
use sha2::{Digest, Sha256};
use unicode_general_category::{get_general_category, GeneralCategory as Category};

pub use sco_pyjson::Value;

pub type Map = sco_pyjson::Map<String, Value>;
pub const MAX_EXAMPLE: usize = 256 * 1024;

// The lowercase exceptions and the Python word predicate use the same UCD as CPython 3.14.
const _: () = {
    assert!(matches!(caseless::UNICODE_VERSION, (16, 0, 0)));
    assert!(matches!(
        unicode_general_category::UNICODE_VERSION,
        (16, 0, 0)
    ));
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError(pub String);

impl ToolError {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ToolError {}

/// Full default Unicode case folding, without normalization or locale rules.
pub fn casefold(text: &str) -> String {
    if text.is_ascii() {
        text.to_ascii_lowercase()
    } else {
        caseless::default_case_fold_str(text)
    }
}

/// Unicode 16 lowercase, including expansions and contextual Greek final sigma.
pub fn lower(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    let mut out = String::with_capacity(text.len());
    for (index, ch) in text.char_indices() {
        match ch {
            'Σ' => {
                let before = text[..index].chars().rev().find(|&c| !case_ignorable(c));
                let after = text[index + ch.len_utf8()..]
                    .chars()
                    .find(|&c| !case_ignorable(c));
                out.push(if before.is_some_and(cased) && !after.is_some_and(cased) {
                    'ς'
                } else {
                    'σ'
                });
            }
            // Unicode 16 uppercase/titlecase entries whose lowercase is not their full fold.
            '\u{13a0}'..='\u{13ef}' => out.push(offset_char(ch, 0x97d0)),
            '\u{13f0}'..='\u{13f5}' => out.push(offset_char(ch, 8)),
            'ẞ' => out.push('ß'),
            '\u{1f88}'..='\u{1f8f}' | '\u{1f98}'..='\u{1f9f}' | '\u{1fa8}'..='\u{1faf}' => {
                out.push(offset_char(ch, -8));
            }
            '\u{1fbc}' | '\u{1fcc}' | '\u{1ffc}' => out.push(offset_char(ch, -9)),
            c if c.is_ascii() => out.push(c.to_ascii_lowercase()),
            c if matches!(
                get_general_category(c),
                Category::UppercaseLetter | Category::TitlecaseLetter
            ) || matches!(c, '\u{2160}'..='\u{216f}' | '\u{24b6}'..='\u{24cf}') =>
            {
                out.extend(std::iter::once(c).default_case_fold());
            }
            c => out.push(c),
        }
    }
    out
}

fn offset_char(ch: char, offset: i32) -> char {
    // The caller supplies a known Unicode 16 case pair; the offset stays within scalar values.
    char::from_u32((ch as u32).wrapping_add_signed(offset)).expect("lowercase mapping is a scalar")
}

fn case_ignorable(ch: char) -> bool {
    matches!(
        get_general_category(ch),
        Category::NonspacingMark
            | Category::EnclosingMark
            | Category::Format
            | Category::ModifierLetter
            | Category::ModifierSymbol
    ) || matches!(
        ch,
        '\'' | '.' | ':' | '\u{00b7}' | '\u{0387}' | '\u{055f}' | '\u{05f4}' | '\u{2018}'
            ..='\u{2019}'
                | '\u{2024}'
                | '\u{2027}'
                | '\u{fe13}'
                | '\u{fe52}'
                | '\u{fe55}'
                | '\u{ff07}'
                | '\u{ff0e}'
                | '\u{ff1a}'
    )
}

// Called only after case-ignorable characters have been skipped.
fn cased(ch: char) -> bool {
    matches!(
        get_general_category(ch),
        Category::UppercaseLetter | Category::LowercaseLetter | Category::TitlecaseLetter
    ) || matches!(
        ch,
        '\u{00aa}' | '\u{00ba}' | '\u{2160}'..='\u{217f}' | '\u{24b6}'..='\u{24e9}'
            | '\u{1f130}'..='\u{1f149}' | '\u{1f150}'..='\u{1f169}' | '\u{1f170}'..='\u{1f189}'
    )
}

/// The characters Python treats as whitespace, including the four information separators.
pub fn py_isspace(c: char) -> bool {
    matches!(
        c,
        '\t'..='\r' | '\u{1c}'..='\u{20}' | '\u{85}' | '\u{a0}' | '\u{1680}'
            | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}'
            | '\u{3000}'
    )
}

/// Python `str.isspace()`: an empty string is false.
pub fn isspace(text: &str) -> bool {
    !text.is_empty() && text.chars().all(py_isspace)
}

/// Strip Python whitespace from both ends.
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(py_isspace)
}

/// Split at runs of Python whitespace, omitting empty fields.
pub fn split(text: &str) -> impl Iterator<Item = &str> {
    text.split(py_isspace).filter(|word| !word.is_empty())
}

/// Test for a JSON string with some non-whitespace content.
pub fn nonempty(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| !py_strip(text).is_empty())
}

/// Count Unicode code points, not bytes or graphemes.
pub fn codepoint_len(text: &str) -> usize {
    text.chars().count()
}

/// Slice with nonnegative Python start/end indices (out-of-range bounds are clipped).
pub fn codepoint_slice(text: &str, start: usize, end: usize) -> &str {
    if start >= end || start >= text.len() {
        return "";
    }
    let mut indices = text.char_indices();
    let Some((start_byte, _)) = indices.nth(start) else {
        return "";
    };
    let end_byte = indices
        .nth(end - start - 1)
        .map_or(text.len(), |(index, _)| index);
    &text[start_byte..end_byte]
}

/// Slice with optional, signed Python bounds and the default step of one.
pub fn py_slice(text: &str, start: Option<isize>, stop: Option<isize>) -> &str {
    let len = if start.is_some_and(|n| n < 0) || stop.is_some_and(|n| n < 0) {
        codepoint_len(text)
    } else {
        text.len()
    };
    let offset = |index: isize| {
        if index < 0 {
            len.saturating_sub(index.unsigned_abs())
        } else {
            index as usize
        }
    };
    codepoint_slice(text, start.map_or(0, offset), stop.map_or(len, offset))
}

/// Python regex `\w`: Unicode alphanumeric characters and underscore.
pub fn is_word(ch: char) -> bool {
    if ch.is_ascii() {
        return ch.is_ascii_alphanumeric() || ch == '_';
    }
    matches!(
        get_general_category(ch),
        Category::UppercaseLetter
            | Category::LowercaseLetter
            | Category::TitlecaseLetter
            | Category::ModifierLetter
            | Category::OtherLetter
            | Category::DecimalNumber
            | Category::LetterNumber
            | Category::OtherNumber
    )
}

/// Python's quoted repr of a Unicode string, including lone surrogate units carried by the codec.
pub fn py_repr(text: &str) -> String {
    use std::fmt::Write as _;

    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(text.len() + 2);
    out.push(quote);
    for ch in text.chars() {
        match ch {
            c if c == quote || c == '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == ' '
                || !matches!(
                    get_general_category(c),
                    Category::Control
                        | Category::Format
                        | Category::Surrogate
                        | Category::PrivateUse
                        | Category::Unassigned
                        | Category::SpaceSeparator
                        | Category::LineSeparator
                        | Category::ParagraphSeparator
                ) =>
            {
                out.push(c)
            }
            c => {
                let code = if sco_pyjson::is_surrogate_stand_in(c) {
                    0xd800 + (u32::from(c) - 0x10f800)
                } else {
                    u32::from(c)
                };
                // Writing formatted digits into a String cannot return fmt::Error.
                match code {
                    0..=0xff => write!(out, "\\x{code:02x}"),
                    0x100..=0xffff => write!(out, "\\u{code:04x}"),
                    _ => write!(out, "\\U{code:08x}"),
                }
                .expect("writing to String");
            }
        }
    }
    out.push(quote);
    out
}

/// Python `round(x)` for a binary float, returning the exact integer value as an f64.
pub fn round(value: f64) -> Result<f64, ToolError> {
    if value.is_nan() {
        return Err(ToolError::new("cannot convert float NaN to integer"));
    }
    if value.is_infinite() {
        return Err(ToolError::new("cannot convert float infinity to integer"));
    }
    Ok(value.round_ties_even() + 0.0)
}

/// Python `round(x, ndigits)`, with decimal rounding before conversion back to binary.
pub fn round_digits(value: f64, ndigits: i32) -> Result<f64, ToolError> {
    // CPython bounds ndigits using the range of binary64 exponents.
    if !value.is_finite() || value == 0.0 || ndigits > 323 {
        return Ok(value);
    }
    if ndigits < -308 {
        return Ok(0.0_f64.copysign(value));
    }
    if ndigits == 0 {
        return Ok(value.round_ties_even());
    }
    let rounded = if ndigits > 0 {
        if value.fract() == 0.0 {
            return Ok(value);
        }
        // Fixed precision formats the exact binary value to decimal, ties to even.
        let precision = ndigits as usize;
        parse_decimal(&format!("{value:.precision$}"))
    } else {
        round_integer_places(value.abs(), ndigits.unsigned_abs() as usize).copysign(value)
    };
    if rounded.is_infinite() {
        Err(ToolError::new("rounded value too large to represent"))
    } else {
        Ok(rounded)
    }
}

fn parse_decimal(decimal: &str) -> f64 {
    // Every input is decimal ASCII produced by fixed float formatting or by editing its digits.
    decimal
        .parse()
        .expect("generated decimal is a float literal")
}

fn round_integer_places(value: f64, places: usize) -> f64 {
    // The truncated float is already an exact integer. Do not divide by a power of ten:
    // the intermediate float could turn a value close to a decimal halfway point into a tie.
    let mut digits = format!("{:.0}", value.trunc()).into_bytes();
    let Some(keep) = digits.len().checked_sub(places) else {
        return 0.0;
    };
    let (prefix, tail) = digits.split_at_mut(keep);
    let up = tail[0] > b'5'
        || tail[0] == b'5'
            && (tail[1..].iter().any(|&d| d != b'0')
                || value.fract() != 0.0
                || prefix.last().is_some_and(|d| d % 2 != 0));
    tail.fill(b'0');
    if up {
        if let Some(i) = prefix.iter().rposition(|&digit| digit != b'9') {
            prefix[i] += 1;
            prefix[i + 1..].fill(b'0');
        } else {
            prefix.fill(b'0');
            digits.insert(0, b'1');
        }
    }
    // Only ASCII digits were written to this buffer.
    parse_decimal(std::str::from_utf8(&digits).expect("generated decimal is ASCII"))
}

/// A lowercase SHA-256 digest of the original bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        out.push(char::from(HEX[(byte >> 4) as usize]));
        out.push(char::from(HEX[(byte & 0xf) as usize]));
    }
    out
}

/// A compiled input schema from the fixed tools/list definitions.
pub struct ArgumentSchema<'a> {
    properties: &'a Map,
    required: &'a [Value],
    dependent: Option<&'a Map>,
    patterns: HashMap<&'a str, Regex>,
}

impl<'a> ArgumentSchema<'a> {
    /// Prepare a complete server-generated input schema, compiling its patterns only once.
    pub fn new(schema: &'a Value) -> Self {
        // Tool schemas are fixed data, not supplied by callers.
        let properties = schema["properties"].as_object().expect("tool properties");
        let required = schema["required"].as_array().expect("required tool keys");
        let mut patterns = HashMap::new();
        for property in properties.values() {
            for spec in [property, &property["items"]] {
                if let Some(pattern) = spec["pattern"].as_str() {
                    patterns.entry(pattern).or_insert_with(|| {
                        Regex::new(&format!(r"\A(?:{pattern})\z")).expect("tool regex is valid")
                    });
                }
            }
        }
        Self {
            properties,
            required,
            dependent: schema["dependentRequired"].as_object(),
            patterns,
        }
    }

    /// Validate supplied arguments in input-key order, then check schema-ordered dependencies.
    pub fn validate(&self, arguments: &Map) -> Result<(), ToolError> {
        if arguments
            .keys()
            .any(|key| !self.properties.contains_key(key))
            || self.required.iter().any(|key| !contains(arguments, key))
        {
            return Err(ToolError::new(
                "Unknown or missing argument; consult tools/list inputSchema",
            ));
        }
        for (key, value) in arguments {
            let spec = &self.properties[key];
            match spec["type"].as_str() {
                Some("string") => {
                    let min = spec["minLength"].as_u64().unwrap_or(0);
                    let max = spec["maxLength"].as_u64().unwrap_or(512);
                    if !bounded_string(value, min, max) {
                        return Err(ToolError::new(format!(
                            "{key} must be a nonempty bounded string"
                        )));
                    }
                }
                Some("array") => {
                    // Every array schema advertises both item bounds and an item schema.
                    let min = spec["minItems"].as_u64().expect("minimum array size");
                    let max = spec["maxItems"].as_u64().expect("maximum array size");
                    let Some(items) = value
                        .as_array()
                        .filter(|items| (min..=max).contains(&(items.len() as u64)))
                    else {
                        return Err(ToolError::new(format!(
                            "{key} must be an array of {min}-{max} items"
                        )));
                    };
                    let item = &spec["items"];
                    if item["type"] == "string" {
                        // String item definitions always declare length limits and a pattern.
                        let min = item["minLength"].as_u64().expect("minimum item length");
                        let max = item["maxLength"].as_u64().expect("maximum item length");
                        if !items.iter().all(|value| {
                            bounded_string(value, min, max) && self.matches(item, value)
                        }) {
                            return Err(ToolError::new(format!(
                                "{key} items must be strings matching the advertised pattern"
                            )));
                        }
                    }
                }
                Some("boolean") => {
                    if !value.is_boolean() {
                        return Err(ToolError::new(format!("{key} must be true or false")));
                    }
                }
                _ => {
                    // The only remaining top-level schema type is a bounded integer.
                    let min = spec["minimum"].as_i64().expect("minimum argument integer");
                    let max = spec["maximum"].as_i64().expect("maximum argument integer");
                    if !value.as_i64().is_some_and(|x| (min..=max).contains(&x)) {
                        return Err(ToolError::new(format!(
                            "{key} must be an integer within the advertised range"
                        )));
                    }
                }
            }
            if spec["enum"]
                .as_array()
                .is_some_and(|choices| !choices.contains(value))
            {
                let noun = if key == "language" {
                    "language"
                } else {
                    "value"
                };
                return Err(ToolError::new(format!("{key} is not an advertised {noun}")));
            }
            if !self.matches(spec, value) {
                return Err(ToolError::new(format!(
                    "{key} does not match the advertised pattern"
                )));
            }
        }
        if let Some(dependent) = self.dependent {
            for (key, needed) in dependent {
                // Dependency definitions are arrays of property names.
                let needed = needed.as_array().expect("dependent argument keys");
                if arguments.contains_key(key)
                    && needed.iter().any(|name| !contains(arguments, name))
                {
                    let names = needed
                        .iter()
                        .map(|name| name.as_str().expect("dependent argument name"))
                        .collect::<Vec<_>>();
                    return Err(ToolError::new(format!(
                        "{key} requires {}",
                        names.join(", ")
                    )));
                }
            }
        }
        Ok(())
    }

    fn matches(&self, spec: &Value, value: &Value) -> bool {
        spec["pattern"].as_str().is_none_or(|pattern| {
            value
                .as_str()
                .is_some_and(|text| self.patterns[pattern].is_match(text))
        })
    }
}

fn bounded_string(value: &Value, min: u64, max: u64) -> bool {
    value.as_str().is_some_and(|text| {
        !py_strip(text).is_empty() && (min..=max).contains(&(codepoint_len(text) as u64))
    })
}

fn contains(arguments: &Map, name: &Value) -> bool {
    // Fixed tool schemas use string property names.
    arguments.contains_key(name.as_str().expect("tool property name"))
}

/// The returned slice and wire cursors for one positional page.
#[derive(Debug, PartialEq, Eq)]
pub struct Page {
    pub range: Range<usize>,
    pub limit: usize,
    pub cursor: String,
    pub next_cursor: Option<String>,
}

/// Page a filtered list using arguments that already passed its tool's schema.
pub fn page(arguments: &Map, default_limit: usize, total_matches: usize) -> Page {
    let start = arguments.get("cursor").map_or(0, |value| {
        // A schema-valid cursor is one to six ASCII decimal digits.
        value
            .as_str()
            .expect("validated cursor string")
            .parse::<usize>()
            .expect("validated cursor digits")
    });
    let limit = arguments.get("limit").map_or(default_limit, |value| {
        // A schema-valid paging limit is at most 100.
        value.as_u64().expect("validated paging limit") as usize
    });
    let end = start.saturating_add(limit);
    Page {
        range: start.min(total_matches)..end.min(total_matches),
        limit,
        cursor: start.to_string(),
        next_cursor: (end < total_matches).then(|| end.to_string()),
    }
}

/// A refusal, an OS exception, or a Unicode encoding/decoding exception.
#[derive(Debug)]
pub enum RootError {
    Refused(ToolError),
    Io(io::Error),
    UnicodeDecode(String),
    UnicodeEncode(String),
}

impl RootError {
    /// The Python exception name used by callers reporting unreadable inputs.
    pub fn python_class(&self) -> &'static str {
        match self {
            Self::Refused(_) => "ToolError",
            Self::Io(error) => python_os_error_class(error),
            Self::UnicodeDecode(_) => "UnicodeDecodeError",
            Self::UnicodeEncode(_) => "UnicodeEncodeError",
        }
    }

    /// Whether Python's FileNotFoundError-only retry would apply.
    pub fn is_not_found(&self) -> bool {
        self.python_class() == "FileNotFoundError"
    }
}

impl From<io::Error> for RootError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<ToolError> for RootError {
    fn from(error: ToolError) -> Self {
        Self::Refused(error)
    }
}

impl fmt::Display for RootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(error) => fmt::Display::fmt(error, f),
            Self::Io(error) => f.write_str(python_os_error_class(error)),
            Self::UnicodeDecode(detail) | Self::UnicodeEncode(detail) => f.write_str(detail),
        }
    }
}

impl std::error::Error for RootError {}

/// The OSError subclass used to report this failure, without disclosing file paths.
pub fn python_os_error_class(error: &io::Error) -> &'static str {
    use io::ErrorKind as Kind;
    #[cfg(windows)]
    if let Some(code) = error.raw_os_error() {
        // CPython translates Windows filesystem errors to errno before choosing the class.
        return match code {
            2 | 3 | 15 | 18 | 53 | 67 | 161 | 206 => "FileNotFoundError",
            5 | 16 | 19..=36 | 65 | 82 | 83 | 108 | 132 | 158 | 167 | 10013 => "PermissionError",
            80 | 183 => "FileExistsError",
            89 | 164 | 215 | 10035..=10037 => "BlockingIOError",
            109 | 232 | 10058 => "BrokenPipeError",
            128 | 129 => "ChildProcessError",
            258 | 10060 => "TimeoutError",
            267 => "NotADirectoryError",
            10004 => "InterruptedError",
            10053 => "ConnectionAbortedError",
            10054 => "ConnectionResetError",
            10061 => "ConnectionRefusedError",
            _ => "OSError",
        };
    }
    #[cfg(unix)]
    match error.raw_os_error() {
        Some(libc::ECHILD) => return "ChildProcessError",
        Some(libc::ESRCH) => return "ProcessLookupError",
        Some(libc::EALREADY | libc::EINPROGRESS) => return "BlockingIOError",
        Some(libc::ESHUTDOWN) => return "BrokenPipeError",
        _ => {}
    }
    match error.kind() {
        Kind::NotFound => "FileNotFoundError",
        Kind::PermissionDenied => "PermissionError",
        Kind::AlreadyExists => "FileExistsError",
        Kind::NotADirectory => "NotADirectoryError",
        Kind::IsADirectory => "IsADirectoryError",
        Kind::WouldBlock => "BlockingIOError",
        Kind::Interrupted => "InterruptedError",
        Kind::BrokenPipe => "BrokenPipeError",
        Kind::ConnectionAborted => "ConnectionAbortedError",
        Kind::ConnectionRefused => "ConnectionRefusedError",
        Kind::ConnectionReset => "ConnectionResetError",
        Kind::TimedOut => "TimeoutError",
        _ => "OSError",
    }
}

/// Strict UTF-8 decoding with Python's position and reason text on failure.
pub fn decode_utf8(bytes: &[u8]) -> Result<&str, RootError> {
    std::str::from_utf8(bytes).map_err(|error| unicode_error(bytes, error))
}

fn unicode_error(bytes: &[u8], error: std::str::Utf8Error) -> RootError {
    let start = error.valid_up_to();
    let (len, reason) = match error.error_len() {
        None => (bytes.len() - start, "unexpected end of data"),
        Some(1) if !matches!(bytes[start], 0xc2..=0xf4) => (1, "invalid start byte"),
        Some(len) => (len, "invalid continuation byte"),
    };
    let where_ = if len == 1 {
        format!("byte 0x{:02x} in position {start}", bytes[start])
    } else {
        format!("bytes in position {start}-{}", start + len - 1)
    };
    RootError::UnicodeDecode(format!("'utf-8' codec can't decode {where_}: {reason}"))
}

/// A root-relative filesystem for the tool data readers. Paths are split POSIX components.
pub trait RootFs: Send + Sync {
    fn read_bytes<'a>(&'a self, parts: &[&str], limit: usize) -> Result<Cow<'a, [u8]>, RootError>;
    fn list_directory(&self, parts: &[&str]) -> Result<Vec<String>, RootError>;
    fn lexists(&self, parts: &[&str]) -> bool;
    /// The configured path if the root uses the host filesystem.
    fn path(&self) -> Option<&Path> {
        None
    }
}

/// A directory on disk, using Python's non-descriptor-relative containment checks.
#[derive(Debug)]
pub struct DiskRoot {
    path: PathBuf,
}

impl DiskRoot {
    /// Use the lexical absolute path, leaving the root itself free to be a symlink.
    pub fn new(path: impl AsRef<Path>) -> io::Result<Self> {
        Ok(Self {
            path: absolute_path(path.as_ref())?,
        })
    }

    fn without_symlinks(&self, parts: &[&str]) -> Result<PathBuf, RootError> {
        let mut path = self.path.clone();
        for part in parts {
            push_disk_component(&mut path, part)?;
            if python_symlink(&path) {
                return Err(ToolError::new("Symlink example paths are refused").into());
            }
        }
        Ok(path)
    }
}

// OS directory names need not be UTF-8. The same stand-ins used by the JSON codec
// carry Python's Windows surrogatepass and POSIX surrogateescape names without loss.
fn disk_name(name: std::ffi::OsString) -> String {
    let name = match name.into_string() {
        Ok(text) => return text,
        Err(name) => name,
    };
    let stand_in = |unit: u16| {
        // Every surrogate maps to one scalar in the codec's reserved interval.
        char::from_u32(0x10f800 + u32::from(unit - 0xd800)).expect("surrogate stand-in")
    };
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        char::decode_utf16(name.encode_wide())
            .map(|ch| ch.unwrap_or_else(|error| stand_in(error.unpaired_surrogate())))
            .collect()
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let mut out = String::new();
        for chunk in name.as_bytes().utf8_chunks() {
            out.push_str(chunk.valid());
            out.extend(
                chunk
                    .invalid()
                    .iter()
                    .map(|&byte| stand_in(0xdc00 + u16::from(byte))),
            );
        }
        out
    }
}

pub(crate) fn push_disk_component(path: &mut PathBuf, name: &str) -> Result<(), RootError> {
    if !sco_pyjson::has_surrogate_stand_in(name) {
        path.push(name);
        return Ok(());
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        let mut wide = Vec::new();
        for c in name.chars() {
            if sco_pyjson::is_surrogate_stand_in(c) {
                wide.push((0xd800 + (u32::from(c) - 0x10f800)) as u16);
            } else {
                wide.extend_from_slice(c.encode_utf16(&mut [0; 2]));
            }
        }
        path.push(std::ffi::OsString::from_wide(&wide));
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let mut bytes = Vec::with_capacity(name.len());
        let mut chars = name.chars().enumerate();
        while let Some((index, c)) = chars.next() {
            if !sco_pyjson::is_surrogate_stand_in(c) {
                bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            } else if matches!(c, '\u{10fc80}'..='\u{10fcff}') {
                bytes.push((u32::from(c) - 0x10fc00) as u8);
            } else {
                let base = disk_name(path.as_os_str().to_owned());
                let from = codepoint_len(&base) + usize::from(!base.ends_with('/')) + index;
                let count = chars
                    .take_while(|&(_, ch)| sco_pyjson::is_surrogate_stand_in(ch))
                    .count();
                let positions = if count == 0 {
                    format!("character {} in position {from}", py_repr(&c.to_string()))
                } else {
                    format!("characters in position {from}-{}", from + count)
                };
                return Err(RootError::UnicodeEncode(format!(
                    "'utf-8' codec can't encode {positions}: surrogates not allowed"
                )));
            }
        }
        path.push(std::ffi::OsString::from_vec(bytes));
    }
    Ok(())
}

#[cfg(windows)]
fn python_symlink(path: &Path) -> bool {
    // Rust groups all name-surrogate reparse tags under is_symlink; Python checks the
    // actual symbolic-link tag. read_link recognizes only symlinks and mount points, and
    // get_target recognizes only mount points (even when the junction's target is missing).
    path.is_symlink() && fs::read_link(path).is_ok() && junction::get_target(path).is_err()
}

#[cfg(not(windows))]
fn python_symlink(path: &Path) -> bool {
    path.is_symlink()
}

impl RootFs for DiskRoot {
    fn read_bytes(&self, parts: &[&str], limit: usize) -> Result<Cow<'_, [u8]>, RootError> {
        check_parts(parts, false)?;
        let path = self.without_symlinks(parts)?;
        if !contained(&resolve_lax(&path), &resolve_lax(&self.path)) {
            return Err(ToolError::new("Example escapes repository root").into());
        }
        read_disk_example(&path, limit).map(Cow::Owned)
    }

    fn list_directory(&self, parts: &[&str]) -> Result<Vec<String>, RootError> {
        check_parts(parts, true)?;
        fs::read_dir(self.without_symlinks(parts)?)?
            .map(|entry| Ok(disk_name(entry?.file_name())))
            .collect()
    }

    fn lexists(&self, parts: &[&str]) -> bool {
        if check_parts(parts, true).is_err() {
            return false;
        }
        let mut path = self.path.clone();
        for part in parts {
            if push_disk_component(&mut path, part).is_err() {
                return false;
            }
        }
        fs::symlink_metadata(path).is_ok()
    }

    fn path(&self) -> Option<&Path> {
        Some(&self.path)
    }
}

pub(crate) fn absolute_path(path: &Path) -> io::Result<PathBuf> {
    // On POSIX, std::path::absolute intentionally preserves `..`, unlike os.path.abspath.
    let absolute = if path.as_os_str().is_empty() {
        std::env::current_dir()?
    } else {
        std::path::absolute(path)?
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        if component == Component::ParentDir {
            normalized.pop();
        } else {
            normalized.push(component.as_os_str());
        }
    }
    Ok(normalized)
}

fn resolve_lax(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }
    // Resolve the existing prefix even when the rest is missing. A dangling junction
    // still has a target: account for it before the containment and metadata checks.
    let mut candidate = Cow::Borrowed(path);
    let mut followed = HashSet::new();
    loop {
        let mut next = None;
        for prefix in candidate.ancestors() {
            // Each prefix comes from this path's ancestor iterator.
            let tail = candidate.strip_prefix(prefix).expect("ancestor of path");
            if prefix != candidate.as_ref() {
                if let Ok(canonical) = prefix.canonicalize() {
                    return canonical.join(tail);
                }
            } else if !followed.is_empty() {
                if let Ok(canonical) = prefix.canonicalize() {
                    return canonical;
                }
            }
            if let Ok(target) = fs::read_link(prefix) {
                if followed.insert(prefix.to_owned()) {
                    let mut target = if target.is_absolute() {
                        target
                    } else {
                        prefix.parent().unwrap_or(prefix).join(target)
                    };
                    if !tail.as_os_str().is_empty() {
                        target.push(tail);
                    }
                    next = Some(target);
                    break;
                }
            }
        }
        match next {
            Some(target) => candidate = Cow::Owned(target),
            None => return candidate.into_owned(),
        }
    }
}

#[cfg(windows)]
fn contained(path: &Path, root: &Path) -> bool {
    let mut parts = path.components();
    root.components().all(|root_part| {
        parts.next().is_some_and(|path_part| {
            path_part == root_part
                || path_part
                    .as_os_str()
                    .to_str()
                    .zip(root_part.as_os_str().to_str())
                    .is_some_and(|(path, root)| {
                        if path.is_ascii() && root.is_ascii() {
                            path.eq_ignore_ascii_case(root)
                        } else {
                            lower(path) == lower(root)
                        }
                    })
        })
    })
}

#[cfg(not(windows))]
fn contained(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
}

#[cfg(windows)]
fn read_disk_example(path: &Path, limit: usize) -> Result<Vec<u8>, RootError> {
    use std::os::windows::fs::OpenOptionsExt;
    use winapi_util::file;

    // Query the pre-open identity without requiring data-read access (like path.stat).
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let before = fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    if !file::typ(&before)?.is_disk() {
        return Err(ToolError::new("Example must be a regular file").into());
    }
    check_regular(&before.metadata()?)?;
    let before_id = file::information(&before)?;
    let after = open_readonly(path, true)?;
    let after_id = file::information(&after)?;
    if (before_id.volume_serial_number(), before_id.file_index())
        != (after_id.volume_serial_number(), after_id.file_index())
    {
        return Err(ToolError::new("Example changed while opening").into());
    }
    read_open_example(&after, limit)
}

#[cfg(unix)]
fn read_disk_example(path: &Path, limit: usize) -> Result<Vec<u8>, RootError> {
    use std::os::unix::fs::MetadataExt;

    let before = path.metadata()?;
    check_regular(&before)?;
    let file = open_readonly(path, true)?;
    let after = file.metadata()?;
    if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
        return Err(ToolError::new("Example changed while opening").into());
    }
    read_open_example(&file, limit)
}

fn check_regular(info: &fs::Metadata) -> Result<(), ToolError> {
    if info.is_file() {
        Ok(())
    } else {
        Err(ToolError::new("Example must be a regular file"))
    }
}

fn read_open_example(file: &File, limit: usize) -> Result<Vec<u8>, RootError> {
    let info = file.metadata()?;
    check_regular(&info)?;
    if info.len() > limit as u64 {
        return Err(example_size_error(limit).into());
    }
    let raw = read_bounded(file, info.len(), limit)?;
    if raw.len() > limit {
        return Err(example_size_error(limit).into());
    }
    Ok(raw)
}

pub(crate) fn open_readonly(path: &Path, nofollow: bool) -> io::Result<File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let flags = libc::O_NONBLOCK | if nofollow { libc::O_NOFOLLOW } else { 0 };
        options.custom_flags(flags);
    }
    #[cfg(not(unix))]
    let _ = nofollow;
    options.open(path)
}

pub(crate) fn read_bounded(
    reader: impl Read,
    nominal_size: u64,
    limit: usize,
) -> io::Result<Vec<u8>> {
    let cap = limit.saturating_add(1) as u64;
    let mut raw = Vec::with_capacity(nominal_size.min(cap) as usize);
    reader.take(cap).read_to_end(&mut raw)?;
    Ok(raw)
}

/// Files in an embedded tree; directories are the prefixes of its relative POSIX names.
#[derive(Debug)]
pub struct MemoryRoot {
    files: &'static [(&'static str, &'static [u8])],
}

impl MemoryRoot {
    pub fn new(files: &'static [(&'static str, &'static [u8])]) -> Self {
        Self { files }
    }

    fn entry(&self, parts: &[&str]) -> Option<MemoryEntry> {
        if parts.is_empty() {
            return Some(MemoryEntry::Directory);
        }
        let mut directory = false;
        for &(path, bytes) in self.files {
            if let Some(tail) = path_suffix(path, parts) {
                if tail.is_empty() {
                    return Some(MemoryEntry::File(bytes));
                }
                directory = true;
            }
        }
        directory.then_some(MemoryEntry::Directory)
    }

    fn lookup(&self, parts: &[&str]) -> Result<MemoryEntry, RootError> {
        self.entry(parts).ok_or_else(|| {
            let kind = if (1..parts.len())
                .any(|n| matches!(self.entry(&parts[..n]), Some(MemoryEntry::File(_))))
            {
                io::ErrorKind::NotADirectory
            } else {
                io::ErrorKind::NotFound
            };
            io::Error::from(kind).into()
        })
    }
}

enum MemoryEntry {
    Directory,
    File(&'static [u8]),
}

impl RootFs for MemoryRoot {
    fn read_bytes(&self, parts: &[&str], limit: usize) -> Result<Cow<'_, [u8]>, RootError> {
        check_parts(parts, false)?;
        let MemoryEntry::File(bytes) = self.lookup(parts)? else {
            return Err(ToolError::new("Example must be a regular file").into());
        };
        if bytes.len() > limit {
            return Err(example_size_error(limit).into());
        }
        Ok(Cow::Borrowed(bytes))
    }

    fn list_directory(&self, parts: &[&str]) -> Result<Vec<String>, RootError> {
        check_parts(parts, true)?;
        if !matches!(self.lookup(parts)?, MemoryEntry::Directory) {
            return Err(io::Error::from(io::ErrorKind::NotADirectory).into());
        }
        let mut names = Vec::new();
        let mut seen = HashSet::new();
        for &(path, _) in self.files {
            if let Some(tail) = path_suffix(path, parts).filter(|tail| !tail.is_empty()) {
                let name = tail.split_once('/').map_or(tail, |(name, _)| name);
                if seen.insert(name) {
                    names.push(name.to_owned());
                }
            }
        }
        Ok(names)
    }

    fn lexists(&self, parts: &[&str]) -> bool {
        check_parts(parts, true).is_ok() && self.entry(parts).is_some()
    }
}

fn path_suffix<'a>(mut path: &'a str, parts: &[&str]) -> Option<&'a str> {
    for (i, part) in parts.iter().enumerate() {
        if i != 0 {
            path = path.strip_prefix('/')?;
        }
        path = path.strip_prefix(*part)?;
    }
    if parts.is_empty() || path.is_empty() {
        Some(path)
    } else {
        path.strip_prefix('/')
    }
}

const INVALID_EXAMPLE: &str = "Invalid repository-relative example path";
const OUTSIDE_ROOT: &str = "Example path must stay inside the repository root";

/// Parse a recorded path like PurePosixPath, folding runs of `/` and `.` components.
pub fn example_parts(name: &str) -> Result<Vec<&str>, ToolError> {
    if py_strip(name).is_empty() || name.contains(['\\', ':', '\0']) {
        return Err(ToolError::new(INVALID_EXAMPLE));
    }
    let parts: Vec<_> = name
        .split('/')
        .filter(|&part| !part.is_empty() && part != ".")
        .collect();
    if name.starts_with('/') || parts.is_empty() || parts.contains(&"..") {
        return Err(ToolError::new(OUTSIDE_ROOT));
    }
    Ok(parts)
}

fn check_parts(parts: &[&str], allow_empty: bool) -> Result<(), ToolError> {
    if parts.iter().any(|part| part.contains(['\\', ':', '\0'])) {
        return Err(ToolError::new(INVALID_EXAMPLE));
    }
    if (!allow_empty && parts.is_empty())
        || parts
            .iter()
            .any(|part| matches!(*part, "" | "." | "..") || part.contains('/'))
    {
        return Err(ToolError::new(OUTSIDE_ROOT));
    }
    Ok(())
}

/// `PurePosixPath.suffix` for a path's final component, including a terminal dot.
pub fn posix_suffix(file_name: &str) -> &str {
    let name = file_name.trim_start_matches('.');
    name.rfind('.').map_or("", |i| &name[i..])
}

fn example_size_error(limit: usize) -> ToolError {
    ToolError::new(format!("Example exceeds {} KiB", limit / 1024))
}

/// Read bounded raw bytes at an already parsed repository-relative path.
pub fn read_example_bytes<'a>(
    root: &'a dyn RootFs,
    parts: &[&str],
    limit: usize,
) -> Result<Cow<'a, [u8]>, RootError> {
    root.read_bytes(parts, limit)
}

/// Read strict UTF-8 and normalize CRLF and lone CR to LF.
pub fn read_example<'a>(
    root: &'a dyn RootFs,
    parts: &[&str],
    limit: usize,
) -> Result<Cow<'a, str>, RootError> {
    read_example_bytes(root, parts, limit).and_then(example_text)
}

/// Read a recorded path, retrying without `sdk/` only for an extracted SDK layout.
pub fn read_recorded_example_bytes<'a>(
    root: &'a dyn RootFs,
    parts: &[&str],
    limit: usize,
) -> Result<Cow<'a, [u8]>, RootError> {
    match read_example_bytes(root, parts, limit) {
        Err(error)
            if error.is_not_found()
                && parts.len() > 1
                && parts[0] == "sdk"
                && !root.lexists(&["sdk"]) =>
        {
            read_example_bytes(root, &parts[1..], limit)
        }
        result => result,
    }
}

/// Read a recorded example as normalized UTF-8 in checkout or archive layout.
pub fn read_recorded_example<'a>(
    root: &'a dyn RootFs,
    parts: &[&str],
    limit: usize,
) -> Result<Cow<'a, str>, RootError> {
    read_recorded_example_bytes(root, parts, limit).and_then(example_text)
}

fn example_text(raw: Cow<'_, [u8]>) -> Result<Cow<'_, str>, RootError> {
    let text = match raw {
        Cow::Borrowed(bytes) => Cow::Borrowed(decode_utf8(bytes)?),
        Cow::Owned(bytes) => match String::from_utf8(bytes) {
            Ok(text) => Cow::Owned(text),
            Err(error) => return Err(unicode_error(error.as_bytes(), error.utf8_error())),
        },
    };
    let Some(first_cr) = text.find('\r') else {
        return Ok(text);
    };
    let mut bytes = text.into_owned().into_bytes();
    let (mut read, mut write) = (first_cr, first_cr);
    while read < bytes.len() {
        let byte = bytes[read];
        read += 1;
        bytes[write] = if byte == b'\r' {
            read += usize::from(bytes.get(read) == Some(&b'\n'));
            b'\n'
        } else {
            byte
        };
        write += 1;
    }
    bytes.truncate(write);
    // The only changes to valid UTF-8 were replacing and deleting single-byte ASCII characters.
    Ok(Cow::Owned(
        String::from_utf8(bytes).expect("normalized UTF-8"),
    ))
}

/// List immediate names, without sorting or following supplied symlinks.
pub fn list_contained_directory(
    root: &dyn RootFs,
    parts: &[&str],
) -> Result<Vec<String>, RootError> {
    root.list_directory(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // The unwraps below assert the expected success/error branch of each literal fixture.

    #[test]
    fn unicode_text_matches_python_314() {
        assert_eq!(
            casefold("Straße ẞΣς İK \u{1c89}"),
            "strasse ssσσ i\u{307}k \u{1c8a}"
        );
        assert_eq!(
            lower("Straße ẞΣς İK \u{1c89}"),
            "straße ßσς i\u{307}k \u{1c8a}"
        );
        assert_eq!(lower("AΣ\u{301}"), "aς\u{301}");
        assert_eq!(lower("AΣ\u{301}A"), "aσ\u{301}a");
        assert_eq!(lower("AΣ'Β"), "aσ'β");
        assert_eq!(
            lower("\u{13a0}\u{ab70}\u{1f88}\u{1fbc}ⅧⒶ"),
            "\u{ab70}\u{ab70}\u{1f80}\u{1fb3}ⅷⓐ"
        );
        assert_eq!(py_strip("\u{1c}\u{a0} a \u{3000}\u{1f}"), "a");
        assert_eq!(py_slice("a😺c", Some(-2), None), "😺c");
        assert_eq!(py_slice("a😺c", None, Some(-1)), "a😺");
        assert_eq!(
            split("a\u{1d}\u{a0}b\u{3000}四").collect::<Vec<_>>(),
            ["a", "b", "四"]
        );
        assert!(isspace("\u{85}\u{202f}\u{2007}"));
        assert!(!isspace("\u{200b}\u{feff}"));
        assert!(!isspace(""));
        let text = "é\u{301}𝟙٢Ⅷ四_😺";
        assert_eq!(codepoint_len(text), 8);
        assert_eq!(codepoint_slice(text, 1, 4), "\u{301}𝟙٢");
        assert_eq!(codepoint_slice(text, 6, 99), "_😺");
        assert_eq!(codepoint_slice(text, 9, 10), "");
        assert_eq!(
            text.chars().filter(|&ch| is_word(ch)).collect::<String>(),
            "é𝟙٢Ⅷ四_"
        );
        assert!(!is_word('\u{203f}'));
    }

    #[test]
    fn repr_uses_python_quotes_printability_and_escape_widths() {
        for (input, expected) in [
            ("", "''"),
            ("a'b", "\"a'b\""),
            ("a\"b", "'a\"b'"),
            ("a'\"b", "'a\\'\"b'"),
            ("back\\slash\r\n\t", r"'back\\slash\r\n\t'"),
            (
                "\u{07}\u{08}\u{0b}\u{0c}\u{1f}\u{7f}\u{85}\u{a0}",
                r"'\x07\x08\x0b\x0c\x1f\x7f\x85\xa0'",
            ),
            (
                "\u{ad}\u{1680}\u{2028}\u{2029}\u{3000}\u{feff}",
                r"'\xad\u1680\u2028\u2029\u3000\ufeff'",
            ),
            ("e\u{301} 𝟙😺四", "'e\u{301} 𝟙😺四'"),
            ("\u{e123}\u{10f800}\u{1fffe}", r"'\ue123\ud800\U0001fffe'"),
            ("\u{10fc80}", r"'\udc80'"),
        ] {
            assert_eq!(py_repr(input), expected);
        }
    }

    #[test]
    fn float_round_matches_python_at_binary_ties_and_decimal_carries() {
        for (input, expected) in [(2.5, 2.0), (3.5, 4.0), (-0.5, 0.0), (-3.5, -4.0)] {
            assert_eq!(round(input).map(f64::to_bits), Ok(f64::to_bits(expected)));
        }
        for (input, digits, expected) in [
            (-0.5, 0, -0.0),
            (2.675, 2, 2.67),
            (1.005, 2, 1.0),
            (0.125, 2, 0.12),
            (0.375, 2, 0.38),
            (94.95, 1, 95.0),
            (250.0, -2, 200.0),
            (350.0, -2, 400.0),
            (250.00000000000003, -2, 300.0),
            (249.99999999999997, -2, 200.0),
            (999.0, -2, 1000.0),
            (-1.0, -2, -0.0),
            (f64::from_bits(1), 323, 0.0),
            (f64::from_bits(1), 324, f64::from_bits(1)),
            (f64::MAX, -309, 0.0),
            (f64::INFINITY, 2, f64::INFINITY),
        ] {
            assert_eq!(
                round_digits(input, digits).map(f64::to_bits),
                Ok(expected.to_bits())
            );
        }
        assert_eq!(
            round_digits(f64::MAX, -308),
            Err(ToolError::new("rounded value too large to represent"))
        );
    }

    #[test]
    fn sha256_hashes_raw_bytes() {
        assert_eq!(
            sha256_hex(b"a\r\nb\r"),
            "464c8c7baee96c964ae5d50b87cbc47ec4b8e8f836d6cb43d412da227eb15c9a"
        );
    }

    #[test]
    fn schema_reports_the_first_refusal_in_python_order() {
        let spec = json!({
            "type":"object", "required":["language"], "additionalProperties":false,
            "properties":{
                "language":{"type":"string","enum":["c"]},
                "text":{"type":"string","minLength":2,"maxLength":3,"pattern":"[a-zé]+"},
                "mode":{"type":"string","enum":["ok"]},
                "flag":{"type":"boolean"},
                "limit":{"type":"integer","minimum":1,"maximum":8},
                "items":{"type":"array","minItems":1,"maxItems":2,
                         "items":{"type":"string","minLength":2,"maxLength":3,"pattern":"[a-zé]+"}},
                "nodes":{"type":"array","minItems":1,"maxItems":1,"items":{"type":"object"}}
            },
            "dependentRequired":{"text":["flag","mode"],"items":["flag"]}
        });
        let schema = ArgumentSchema::new(&spec);
        for (args, error) in [
            (
                json!({"flag":1}),
                "Unknown or missing argument; consult tools/list inputSchema",
            ),
            (
                json!({"unexpected":0,"language":2}),
                "Unknown or missing argument; consult tools/list inputSchema",
            ),
            (
                json!({"language":" ","flag":1}),
                "language must be a nonempty bounded string",
            ),
            (
                json!({"language":"lua"}),
                "language is not an advertised language",
            ),
            (
                json!({"language":"c","text":"\u{3000}\u{a0}"}),
                "text must be a nonempty bounded string",
            ),
            (
                json!({"language":"c","text":"a\n"}),
                "text does not match the advertised pattern",
            ),
            (
                json!({"language":"c","mode":"x"}),
                "mode is not an advertised value",
            ),
            (
                json!({"language":"c","flag":0,"limit":false}),
                "flag must be true or false",
            ),
            (
                json!({"language":"c","limit":false,"flag":0}),
                "limit must be an integer within the advertised range",
            ),
            (
                json!({"language":"c","limit":1.0}),
                "limit must be an integer within the advertised range",
            ),
            (
                json!({"language":"c","limit":9}),
                "limit must be an integer within the advertised range",
            ),
            (
                json!({"language":"c","items":[]}),
                "items must be an array of 1-2 items",
            ),
            (
                json!({"language":"c","items":[null]}),
                "items items must be strings matching the advertised pattern",
            ),
            (
                json!({"language":"c","items":["a\n"]}),
                "items items must be strings matching the advertised pattern",
            ),
            (
                json!({"language":"c","items":["ab"],"text":"ééé","mode":"ok"}),
                "text requires flag, mode",
            ),
            (
                json!({"language":"c","items":["ab"]}),
                "items requires flag",
            ),
        ] {
            assert_eq!(
                schema.validate(args.as_object().unwrap()),
                Err(ToolError::new(error))
            );
        }
        let accepted = json!({"language":"c","text":"ééé","flag":true,"mode":"ok","nodes":[null]});
        assert_eq!(schema.validate(accepted.as_object().unwrap()), Ok(()));
    }

    #[test]
    fn paging_clips_slices_but_preserves_user_offsets() {
        let first = page(&Map::new(), 5, 6);
        assert_eq!(
            first,
            Page {
                range: 0..5,
                limit: 5,
                cursor: "0".to_owned(),
                next_cursor: Some("5".to_owned())
            }
        );
        for (cursor, range) in [("4", 4..6), ("6", 6..6), ("999999", 6..6)] {
            let args = json!({"cursor":cursor,"limit":2});
            let selected = page(args.as_object().unwrap(), 25, 6);
            assert_eq!(
                selected,
                Page {
                    range,
                    limit: 2,
                    cursor: cursor.to_owned(),
                    next_cursor: None
                }
            );
        }
    }

    #[test]
    fn example_paths_are_lexical_posix_components() {
        assert_eq!(
            example_parts("./sdk//examples/./probe.c/").unwrap(),
            ["sdk", "examples", "probe.c"]
        );
        assert_eq!(example_parts("./ ").unwrap(), [" "]);
        for path in ["", "\u{3000}", "sdk\\probe.c", "C:probe.c", "one\0two"] {
            assert_eq!(example_parts(path), Err(ToolError::new(INVALID_EXAMPLE)));
        }
        for path in ["//sdk/probe.c", "sdk/a/../probe.c", "././"] {
            assert_eq!(example_parts(path), Err(ToolError::new(OUTSIDE_ROOT)));
        }
        assert_eq!(posix_suffix(".c"), "");
        assert_eq!(posix_suffix("..probe.C"), ".C");
        assert_eq!(posix_suffix("foo."), ".");
    }

    #[test]
    fn memory_root_models_files_directories_and_archive_fallback() {
        let archive = MemoryRoot::new(&[
            ("examples/z.c", b"a\r\nb\r"),
            ("examples/section/a.c", b"ok"),
            ("examples/section/b.c", b"\xe2\x82"),
            ("examples-extra/other.c", b"somewhere else"),
        ]);
        let path = ["sdk", "examples", "z.c"];
        let raw = read_recorded_example_bytes(&archive, &path, 5).unwrap();
        assert!(matches!(raw, Cow::Borrowed(_)));
        assert_eq!(raw.as_ref(), b"a\r\nb\r");
        assert_eq!(read_recorded_example(&archive, &path, 5).unwrap(), "a\nb\n");
        assert_eq!(
            list_contained_directory(&archive, &["examples"]).unwrap(),
            ["z.c", "section"]
        );
        assert!(read_example_bytes(&archive, &path, MAX_EXAMPLE)
            .unwrap_err()
            .is_not_found());
        let error =
            read_example_bytes(&archive, &["examples", "section"], MAX_EXAMPLE).unwrap_err();
        assert_eq!(error.to_string(), "Example must be a regular file");
        assert!(matches!(error, RootError::Refused(_)));
        assert_eq!(
            read_example_bytes(&archive, &["examples", "z.c"], 4)
                .unwrap_err()
                .to_string(),
            "Example exceeds 0 KiB"
        );
        assert_eq!(
            read_example_bytes(&archive, &["examples", "z.c", "child"], MAX_EXAMPLE)
                .unwrap_err()
                .python_class(),
            "NotADirectoryError"
        );
        let utf8 =
            read_example(&archive, &["examples", "section", "b.c"], MAX_EXAMPLE).unwrap_err();
        assert_eq!(utf8.python_class(), "UnicodeDecodeError");
        assert_eq!(
            utf8.to_string(),
            "'utf-8' codec can't decode bytes in position 0-1: unexpected end of data"
        );
        assert_eq!(
            read_example(&archive, &["examples", "../x"], MAX_EXAMPLE)
                .unwrap_err()
                .to_string(),
            OUTSIDE_ROOT
        );

        let checkout = MemoryRoot::new(&[("sdk/other", b""), ("examples/z.c", b"archive only")]);
        assert!(read_recorded_example(&checkout, &path, MAX_EXAMPLE)
            .unwrap_err()
            .is_not_found());
        let file = MemoryRoot::new(&[("sdk", b""), ("examples/z.c", b"archive only")]);
        assert_eq!(
            read_recorded_example(&file, &path, MAX_EXAMPLE)
                .unwrap_err()
                .python_class(),
            "NotADirectoryError"
        );
    }
}
