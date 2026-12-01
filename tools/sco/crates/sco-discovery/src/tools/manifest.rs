// SPDX-License-Identifier: GPL-3.0-only
//! Byte-oriented plugin.ini validation, with the same first-failure rules as sco-plugin-check.

use crate::core::{Map, ToolError, Value};
use crate::registry::Discovery;

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

const SCO_API_VERSION: (u16, u16) = (1, 1);
const MAX_MANIFEST_BYTES: usize = 16 * 1024;
const MANIFEST_KEYS: [&str; 8] = [
    "id", "name", "version", "author", "api", "kind", "entry", "requires",
];
const SETTING_FIELDS: [&str; 5] = ["default", "min", "max", "label", "help"];

const VALIDATION_CONCLUSIONS: [&str; 3] = [
    concat!(
        "Manifest rules are sco-plugin-check's read_manifest (the host's manifest.cpp and settings_ini.cpp): ",
        "the reader stops at the first failure, so fix and re-check. ",
        "It does not check that entry exists, that required capabilities have providers, or load the plugin.",
    ),
    concat!(
        "Widget findings restate the sco_widgets.h invariants; the host refuses the whole panel at its first violation. ",
        "Panel id/title, node_stride, size fields, pointer readability, renderer markup in labels and the game thread are not checked.",
    ),
    "Pure validation of the supplied text: no file is read or written and nothing is executed.",
];

struct ManifestRefused {
    line: Option<usize>,
    message: String,
}

impl ManifestRefused {
    fn global(message: impl Into<String>) -> Self {
        Self {
            line: None,
            message: message.into(),
        }
    }

    fn at(line: usize, reason: impl fmt::Display) -> Self {
        Self {
            line: Some(line),
            message: format!("plugin.ini line {line}: {reason}"),
        }
    }

    fn into_finding(self) -> Value {
        object([
            ("line", self.line.map_or(Value::Null, Value::from)),
            ("message", Value::String(self.message)),
        ])
    }
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

fn text(raw: &[u8]) -> Cow<'_, str> {
    String::from_utf8_lossy(raw)
}

fn space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

fn trim_start(mut raw: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] = raw {
        raw = rest;
    }
    raw
}

fn trim(raw: &[u8]) -> &[u8] {
    let mut raw = trim_start(raw);
    while let [rest @ .., b' ' | b'\t' | b'\r'] = raw {
        raw = rest;
    }
    raw
}

fn strip_comment(raw: &[u8], respect_quotes: bool) -> &[u8] {
    let mut quoted = false;
    let mut after_space = true;
    for (index, &byte) in raw.iter().enumerate() {
        if respect_quotes && byte == b'"' {
            quoted = !quoted;
        } else if !quoted && after_space && matches!(byte, b';' | b'#') {
            return &raw[..index];
        }
        after_space = space(byte);
    }
    raw
}

fn split_once(raw: &[u8], separator: u8) -> Option<(&[u8], &[u8])> {
    let index = raw.iter().position(|&byte| byte == separator)?;
    Some((&raw[..index], &raw[index + 1..]))
}

fn id_chars(raw: &[u8]) -> bool {
    raw.iter()
        .all(|&byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

fn valid_word(raw: &[u8], maximum: usize) -> bool {
    (1..=maximum).contains(&raw.len()) && id_chars(raw)
}

fn valid_capability(raw: &[u8]) -> bool {
    (1..=63).contains(&raw.len())
        && raw
            .split(|&byte| byte == b'.')
            .all(|part| !part.is_empty() && id_chars(part))
}

fn printable(raw: &[u8]) -> bool {
    raw.iter().all(|&byte| byte >= 0x20 && byte != 0x7f)
}

fn valid_text(raw: &[u8], maximum: usize) -> bool {
    (1..=maximum).contains(&raw.len()) && printable(raw)
}

fn valid_entry(raw: &[u8]) -> bool {
    (1..=63).contains(&raw.len())
        && !matches!(raw, b"." | b"..")
        && raw
            .iter()
            .all(|&byte| byte >= 0x20 && !b"/\\:*?\"<>|".contains(&byte))
}

fn parse_ascii<T: FromStr>(raw: &[u8]) -> Option<T> {
    std::str::from_utf8(raw).ok()?.parse().ok()
}

fn parse_api(raw: &[u8]) -> Option<(u16, u16)> {
    fn part(raw: &[u8]) -> Option<u16> {
        if !(1..=5).contains(&raw.len()) || !raw.iter().all(u8::is_ascii_digit) {
            return None;
        }
        parse_ascii(raw)
    }

    let (major, minor) = split_once(raw, b'.')?;
    Some((part(major)?, part(minor)?))
}

fn without_sign(raw: &[u8]) -> &[u8] {
    match raw {
        [b'+' | b'-', rest @ ..] => rest,
        _ => raw,
    }
}

fn parse_i64(raw: &[u8]) -> Option<i64> {
    let digits = without_sign(raw);
    if !(1..=19).contains(&digits.len()) || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    parse_ascii(raw)
}

fn after_digits(raw: &[u8]) -> Option<&[u8]> {
    let count = raw.iter().take_while(|byte| byte.is_ascii_digit()).count();
    (count != 0).then(|| &raw[count..])
}

fn parse_f64(raw: &[u8]) -> Option<f64> {
    if raw.len() > 64 {
        return None;
    }
    let mut rest = after_digits(without_sign(raw))?;
    if let [b'.', fraction @ ..] = rest {
        rest = after_digits(fraction)?;
    }
    if let [b'e' | b'E', exponent @ ..] = rest {
        rest = after_digits(without_sign(exponent))?;
    }
    if !rest.is_empty() {
        return None;
    }
    let value: f64 = parse_ascii(raw)?;
    value.is_finite().then_some(value)
}

/// The C `%.17g` spelling of a finite double, as used in setting findings.
#[derive(PartialEq, PartialOrd)]
struct General17(f64);

impl fmt::Display for General17 {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Round to 17 significant digits first (ties to even), then choose notation
        // using the rounded exponent. This also handles a carry across a power of ten.
        let rounded = format!("{:.16e}", self.0.abs());
        // The value is finite, and lower exponential format has a decimal point at this precision.
        let (mantissa, exponent) = rounded.split_once('e').expect("finite exponential form");
        let exponent: i32 = exponent.parse().expect("decimal exponent fits i32");
        let (leading, fraction) = mantissa.split_once('.').expect("16 fractional digits");
        let fraction = fraction.trim_end_matches('0');

        if self.0.is_sign_negative() {
            out.write_str("-")?;
        }
        if !(-4..17).contains(&exponent) {
            out.write_str(leading)?;
            if !fraction.is_empty() {
                out.write_str(".")?;
                out.write_str(fraction)?;
            }
            return write!(out, "e{exponent:+03}");
        }
        if exponent < 0 {
            out.write_str("0.")?;
            for _ in 0..(-exponent - 1) {
                out.write_str("0")?;
            }
            out.write_str(leading)?;
            return out.write_str(fraction);
        }

        let places = exponent as usize;
        let (integer, fraction) = fraction.split_at(places.min(fraction.len()));
        out.write_str(leading)?;
        out.write_str(integer)?;
        for _ in integer.len()..places {
            out.write_str("0")?;
        }
        if !fraction.is_empty() {
            out.write_str(".")?;
            out.write_str(fraction)?;
        }
        Ok(())
    }
}

struct Token<'a> {
    text: &'a [u8],
    quoted: bool,
}

struct BadQuote;

struct Lexer<'a> {
    rest: &'a [u8],
}

fn at_token_end(rest: &[u8]) -> bool {
    rest.first().is_none_or(|&byte| space(byte))
}

impl<'a> Lexer<'a> {
    fn skip(&mut self) {
        self.rest = trim_start(self.rest);
    }

    fn next(&mut self) -> Result<Option<Token<'a>>, BadQuote> {
        self.skip();
        if self.rest.is_empty() {
            return Ok(None);
        }
        if let Some(after_quote) = self.rest.strip_prefix(b"\"") {
            let (text, rest) = split_once(after_quote, b'"').ok_or(BadQuote)?;
            if !at_token_end(rest) {
                return Err(BadQuote);
            }
            self.rest = rest;
            return Ok(Some(Token { text, quoted: true }));
        }
        let end = self
            .rest
            .iter()
            .position(|&byte| space(byte) || byte == b'"')
            .unwrap_or(self.rest.len());
        let (text, rest) = self.rest.split_at(end);
        if rest.starts_with(b"\"") {
            return Err(BadQuote);
        }
        self.rest = rest;
        Ok(Some(Token {
            text,
            quoted: false,
        }))
    }
}

enum SettingKind<'a> {
    Bool,
    Int,
    Float,
    String,
    Enum(Vec<&'a str>),
}

impl SettingKind<'_> {
    fn name(&self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Float => "float",
            Self::String => "string",
            Self::Enum(_) => "enum",
        }
    }
}

struct Setting<'a> {
    name: &'a [u8],
    kind: &'static str,
}

struct SettingSite<'a> {
    line: usize,
    name: &'a [u8],
}

impl SettingSite<'_> {
    fn refuse(&self, reason: impl fmt::Display) -> ManifestRefused {
        ManifestRefused::at(
            self.line,
            format_args!("setting '{}': {reason}", text(self.name)),
        )
    }
}

struct SettingFields<'a> {
    default: Option<&'a [u8]>,
    min: Option<&'a [u8]>,
    max: Option<&'a [u8]>,
    label: Option<&'a [u8]>,
    help: Option<&'a [u8]>,
}

impl SettingFields<'_> {
    fn check_labels(&self, site: &SettingSite<'_>) -> Result<(), ManifestRefused> {
        if self.label.is_some_and(|label| !valid_text(label, 63)) {
            return Err(site.refuse("label must be 1-63 printable characters"));
        }
        if self.help.is_some_and(|help| !valid_text(help, 255)) {
            return Err(site.refuse("help must be 1-255 printable characters"));
        }
        Ok(())
    }
}

fn setting_kind<'a>(
    lexer: &mut Lexer<'a>,
    site: &SettingSite<'_>,
) -> Result<SettingKind<'a>, ManifestRefused> {
    lexer.skip();
    if let Some(after_open) = lexer.rest.strip_prefix(b"enum(") {
        let (list, rest) =
            split_once(after_open, b')').ok_or_else(|| site.refuse("enum( needs a closing )"))?;
        if !at_token_end(rest) {
            return Err(site.refuse("expected a space after the type"));
        }
        lexer.rest = rest;
        let mut choices = Vec::new();
        for choice in list.split(|&byte| byte == b',').map(trim) {
            if !valid_word(choice, 31) {
                return Err(site.refuse("enum choices are a comma list of 1-31 of [a-z0-9_]"));
            }
            // A valid word consists entirely of ASCII bytes.
            let choice = std::str::from_utf8(choice).expect("ASCII enum choice");
            if choices.contains(&choice) {
                return Err(site.refuse("enum lists a choice twice"));
            }
            if choices.len() == 16 {
                return Err(site.refuse("enum lists more than 16 choices"));
            }
            choices.push(choice);
        }
        return Ok(SettingKind::Enum(choices));
    }

    let Ok(Some(Token {
        text: spelling,
        quoted: false,
    })) = lexer.next()
    else {
        return Err(site.refuse("missing type (bool, int, float, string or enum(a,b,c))"));
    };
    match spelling {
        b"bool" => Ok(SettingKind::Bool),
        b"int" => Ok(SettingKind::Int),
        b"float" => Ok(SettingKind::Float),
        b"string" => Ok(SettingKind::String),
        _ => Err(site.refuse("type must be bool, int, float, string or enum(a,b,c)")),
    }
}

fn check_numeric<T: PartialOrd + fmt::Display>(
    fields: SettingFields<'_>,
    site: &SettingSite<'_>,
    parse: impl Fn(&[u8]) -> Option<T>,
    number_name: &str,
) -> Result<(), ManifestRefused> {
    let number = |field: &str, raw: &[u8]| {
        parse(raw).ok_or_else(|| {
            site.refuse(format_args!("{field} '{}' is not {number_name}", text(raw)))
        })
    };
    let min = fields
        .min
        .map(|raw| number("min", raw).map(|value| (raw, value)))
        .transpose()?;
    let max = fields
        .max
        .map(|raw| number("max", raw).map(|value| (raw, value)))
        .transpose()?;
    if let (Some((raw_min, min)), Some((raw_max, max))) = (&min, &max) {
        if min > max {
            return Err(site.refuse(format_args!(
                "min {} is above max {}",
                text(raw_min),
                text(raw_max)
            )));
        }
    }
    fields.check_labels(site)?;

    if let Some(raw) = fields.default {
        let value = number("default", raw)?;
        if let Some((_, min)) = min.filter(|(_, min)| &value < min) {
            return Err(site.refuse(format_args!("default {value} is below min {min}")));
        }
        if let Some((_, max)) = max.filter(|(_, max)| &value > max) {
            return Err(site.refuse(format_args!("default {value} is above max {max}")));
        }
    }
    Ok(())
}

fn check_setting(
    kind: &SettingKind<'_>,
    fields: SettingFields<'_>,
    site: &SettingSite<'_>,
) -> Result<(), ManifestRefused> {
    match kind {
        SettingKind::Int => return check_numeric(fields, site, parse_i64, "an integer"),
        SettingKind::Float => {
            return check_numeric(
                fields,
                site,
                |raw| parse_f64(raw).map(General17),
                "a number",
            )
        }
        _ => {}
    }
    if fields.min.is_some() || fields.max.is_some() {
        return Err(site.refuse("min and max apply to int and float only"));
    }
    fields.check_labels(site)?;
    let Some(value) = fields.default else {
        return Ok(());
    };
    match kind {
        SettingKind::Bool if !matches!(value, b"true" | b"false") => Err(site.refuse(
            format_args!("default '{}' is not true or false", text(value)),
        )),
        SettingKind::String if value.len() > 255 || !printable(value) => {
            Err(site.refuse("default a string is at most 255 printable characters"))
        }
        SettingKind::Enum(choices) if !choices.iter().any(|choice| choice.as_bytes() == value) => {
            Err(site.refuse(format_args!(
                "default '{}' is not one of {}",
                text(value),
                choices.join(", ")
            )))
        }
        _ => Ok(()),
    }
}

fn setting_line<'a>(
    line: &'a [u8],
    settings: &[Setting<'_>],
    number: usize,
) -> Result<Setting<'a>, ManifestRefused> {
    let (name, rest) = split_once(line, b'=')
        .ok_or_else(|| ManifestRefused::at(number, "expected name = type ..."))?;
    let name = trim(name);
    if !valid_word(name, 31) {
        return Err(ManifestRefused::at(
            number,
            "setting name must be 1-31 of [a-z0-9_]",
        ));
    }

    let site = SettingSite { line: number, name };
    if settings.iter().any(|setting| setting.name == name) {
        return Err(site.refuse("declared twice"));
    }
    if settings.len() == 32 {
        return Err(site.refuse("more than 32 settings"));
    }

    let mut lexer = Lexer { rest };
    let kind = setting_kind(&mut lexer, &site)?;
    let bad_quote = |_| site.refuse("a quote is not closed, or not at the start of a value");
    let mut fields = [None; SETTING_FIELDS.len()];
    while let Some(key) = lexer.next().map_err(bad_quote)? {
        let Some(index) = SETTING_FIELDS
            .iter()
            .position(|field| !key.quoted && field.as_bytes() == key.text)
        else {
            return Err(site.refuse(format_args!(
                "unknown field '{}' (default, min, max, label, help)",
                text(key.text)
            )));
        };
        let field = SETTING_FIELDS[index];
        if fields[index].is_some() {
            return Err(site.refuse(format_args!("field '{field}' given twice")));
        }
        let Some(value) = lexer.next().map_err(bad_quote)? else {
            return Err(site.refuse(format_args!("field '{field}' needs a value")));
        };
        fields[index] = Some(value.text);
    }
    let [default, min, max, label, help] = fields;
    check_setting(
        &kind,
        SettingFields {
            default,
            min,
            max,
            label,
            help,
        },
        &site,
    )?;
    Ok(Setting {
        name,
        kind: kind.name(),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Top,
    Settings,
    Skipped,
}

fn missing_key(key: &str) -> ManifestRefused {
    ManifestRefused::global(format!("plugin.ini: missing key '{key}'"))
}

fn read_manifest(raw: &[u8], notes: &mut Vec<Value>) -> Result<Map, ManifestRefused> {
    if raw.len() > MAX_MANIFEST_BYTES {
        return Err(ManifestRefused::global(format!(
            "plugin.ini: too big (over {MAX_MANIFEST_BYTES} bytes)"
        )));
    }
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
    let raw = raw.strip_suffix(b"\n").unwrap_or(raw);
    let mut values = Vec::new();
    let mut requires = Vec::new();
    let mut settings = Vec::new();
    let mut api_version = None;
    let mut section = Section::Top;
    let mut seen_settings = false;

    for (index, raw_line) in raw.split(|&byte| byte == b'\n').enumerate() {
        let number = index + 1;
        let line = trim(strip_comment(raw_line, section == Section::Settings));
        if line.is_empty() {
            continue;
        }
        let refuse = |reason| ManifestRefused::at(number, reason);
        if let Some(inner) = line.strip_prefix(b"[") {
            let name = trim(
                inner
                    .strip_suffix(b"]")
                    .ok_or_else(|| refuse("a [section] line ends with ]"))?,
            );
            if name == b"settings" {
                if seen_settings {
                    return Err(refuse("duplicate section '[settings]'"));
                }
                seen_settings = true;
                section = Section::Settings;
            } else {
                section = Section::Skipped;
                notes.push(Value::String(format!(
                    "plugin.ini line {number}: section '[{}]' skipped (a later minor's)",
                    text(name)
                )));
            }
            continue;
        }
        if section == Section::Settings {
            settings.push(setting_line(line, &settings, number)?);
            continue;
        }
        if section == Section::Skipped {
            continue;
        }

        let (key, value) = split_once(line, b'=').ok_or_else(|| refuse("expected key = value"))?;
        let (key, value) = (trim(key), trim(value));
        let Some(name) = MANIFEST_KEYS
            .into_iter()
            .find(|name| name.as_bytes() == key)
        else {
            notes.push(Value::String(format!(
                "plugin.ini line {number}: unknown key '{}' ignored (a later minor's)",
                text(key)
            )));
            continue;
        };
        if values.iter().any(|&(key, _)| key == name) {
            return Err(ManifestRefused::at(
                number,
                format_args!("duplicate key '{name}'"),
            ));
        }
        match name {
            "id" if !valid_word(value, 31) => return Err(refuse("id must be 1-31 of [a-z0-9_]")),
            "id" if matches!(value, b"sco" | b"host" | b"menu" | b"game") => {
                return Err(refuse("id is reserved"))
            }
            "name" | "author" if !valid_text(value, 63) => {
                return Err(ManifestRefused::at(
                    number,
                    format_args!("{name} must be 1-63 printable characters"),
                ))
            }
            "version" if !valid_text(value, 31) => {
                return Err(refuse("version must be 1-31 printable characters"))
            }
            "api" => {
                api_version =
                    Some(parse_api(value).ok_or_else(|| refuse("api must be <major>.<minor>"))?);
            }
            "kind" if !matches!(value, b"native" | b"lua" | b"data") => {
                return Err(refuse("kind must be native, lua or data"))
            }
            "entry" if !valid_entry(value) => {
                return Err(refuse("entry must be a file name in the plugin folder"))
            }
            "requires" => {
                for capability in value.split(|&byte| byte == b',').map(trim) {
                    if !valid_capability(capability) {
                        return Err(refuse("requires must be a comma list of capability names"));
                    }
                    if requires.contains(&capability) {
                        return Err(refuse("requires lists a capability twice"));
                    }
                    if requires.len() == 16 {
                        return Err(refuse("requires lists more than 16 capabilities"));
                    }
                    requires.push(capability);
                }
            }
            _ => {}
        }
        values.push((name, value));
    }

    let get = |name: &str| {
        values
            .iter()
            .find_map(|&(key, value)| (key == name).then_some(value))
    };
    let required = |name: &str| get(name).ok_or_else(|| missing_key(name));
    let id = required("id")?;
    required("name")?;
    required("version")?;
    let api = required("api")?;
    let kind = required("kind")?;
    let has_entry = get("entry").is_some();
    if kind == b"data" && has_entry {
        return Err(ManifestRefused::global(
            "plugin.ini: a data pack has no entry",
        ));
    }
    if kind != b"data" && !has_entry {
        return Err(missing_key("entry"));
    }
    if kind == b"data" && !settings.is_empty() {
        return Err(ManifestRefused::global(
            "plugin.ini: a data pack has no settings",
        ));
    }
    for &capability in &requires {
        if capability == id
            || capability
                .strip_prefix(id)
                .is_some_and(|tail| tail.starts_with(b"."))
        {
            return Err(ManifestRefused::global(format!(
                "plugin.ini: requires '{}' names the plugin itself (a requires cycle)",
                text(capability)
            )));
        }
    }
    let (sdk_major, sdk_minor) = SCO_API_VERSION;
    // The required API key was parsed when it was encountered.
    let (major, minor) = api_version.expect("required API version");
    if major != sdk_major || minor > sdk_minor {
        return Err(ManifestRefused::global(format!(
            "plugin.ini: api {}, but this SDK is {sdk_major}.{sdk_minor}",
            text(api)
        )));
    }

    let mut capabilities = Some(Value::Array(
        requires
            .into_iter()
            .map(|raw| Value::from(text(raw)))
            .collect(),
    ));
    let mut parsed = Map::with_capacity(values.len() + 2);
    for (key, raw) in values {
        let value = if key == "requires" {
            // Keys are unique. Replace the original requires value at its input position.
            capabilities
                .take()
                .expect("capability list has not been inserted")
        } else {
            Value::from(text(raw))
        };
        parsed.insert(key.to_owned(), value);
    }
    if let Some(capabilities) = capabilities {
        parsed.insert("requires".to_owned(), capabilities);
    }
    let settings = settings
        .into_iter()
        .map(|setting| {
            object([
                ("name", Value::from(text(setting.name))),
                ("type", Value::from(setting.kind)),
            ])
        })
        .collect();
    parsed.insert("settings".to_owned(), Value::Array(settings));
    Ok(parsed)
}

fn check_manifest(source: &str, folder: Option<&str>) -> Value {
    let mut notes = Vec::new();
    let parsed = if sco_pyjson::has_surrogate_stand_in(source) {
        Err(ManifestRefused::global(
            "plugin.ini text has a lone surrogate; it is not UTF-8",
        ))
    } else {
        read_manifest(source.as_bytes(), &mut notes)
    };
    let (parsed, finding) = match parsed {
        Ok(parsed) => {
            let finding = folder.and_then(|folder| {
                // A successfully parsed manifest has a required string id.
                let id = parsed["id"].as_str().expect("manifest id");
                (folder != id).then(|| {
                    ManifestRefused::global(format!("id '{id}' does not match folder '{folder}'"))
                })
            });
            (Value::Object(parsed), finding)
        }
        Err(error) => (Value::Null, Some(error)),
    };
    let valid = finding.is_none();
    let findings = finding
        .into_iter()
        .map(ManifestRefused::into_finding)
        .collect();
    let (major, minor) = SCO_API_VERSION;
    object([
        ("valid", Value::Bool(valid)),
        ("findings", Value::Array(findings)),
        ("notes", Value::Array(notes)),
        ("parsed", parsed),
        ("folder_checked", Value::Bool(folder.is_some())),
        ("sdk_api", Value::String(format!("{major}.{minor}"))),
    ])
}

pub fn validate_manifest_and_widgets(_d: &Discovery, args: &Map) -> Result<Value, ToolError> {
    // The registry has already validated the required text and optional folder/array types.
    let source = args["plugin_ini"].as_str().expect("manifest text argument");
    let folder = args
        .get("folder")
        .map(|value| value.as_str().expect("folder argument"));
    let widget_args = args.get("widgets");
    let manifest = check_manifest(source, folder);
    let mut valid = matches!(manifest["valid"], Value::Bool(true));
    let mut result = Map::with_capacity(3 + usize::from(widget_args.is_some()));
    result.insert("manifest".to_owned(), manifest);
    if let Some(widget_args) = widget_args {
        let nodes = widget_args.as_array().expect("widget array argument");
        for (index, node) in nodes.iter().enumerate() {
            super::widgets::widget_node_shape(index, node)?;
        }
        let widgets = super::widgets::check_widgets(nodes);
        valid &= matches!(widgets["valid"], Value::Bool(true));
        result.insert("widgets".to_owned(), widgets);
    }
    result.insert("valid".to_owned(), Value::Bool(valid));
    result.insert(
        "conclusions".to_owned(),
        Value::Array(
            VALIDATION_CONCLUSIONS
                .into_iter()
                .map(Value::from)
                .collect(),
        ),
    );
    Ok(Value::Object(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::testing::{catalogue_fixture, discovery};
    use sco_pyjson::dumps;
    use std::fmt::Write as _;

    // The expected findings and ordered objects below were captured from Python's check_manifest.
    const BASE: &str =
        "id = example\nname = Example\nversion = 1\napi = 1.1\nkind = native\nentry = addon.bin\n";
    const BASE_VALID: &str = concat!(
        r#"{"valid":true,"findings":[],"notes":[],"parsed":{"id":"example","name":"Example","#,
        r#""version":"1","api":"1.1","kind":"native","entry":"addon.bin","requires":[],"settings":[]},"#,
        r#""folder_checked":false,"sdk_api":"1.1"}"#,
    );
    const LUA: &str =
        "kind=lua\nentry=boot\x7f.lua\nname=Left=Right\nid=lua_probe\napi=00001.00000\nversion=0";
    const DATA: &str = concat!(
        "id=catalog_sample\nname=Catalog Sample\nversion=beta\napi=1.0\nkind=data\n",
        "[settings]\n; empty settings section\n",
    );

    fn assert_refusal(source: &str, line: Option<usize>, message: &str, notes: &[&str]) {
        let notes = Value::Array(notes.iter().copied().map(Value::from).collect());
        assert_eq!(
            dumps(&check_manifest(source, None)),
            format!(
                concat!(
                    r#"{{"valid":false,"findings":[{{"line":{line},"message":{message}}}],"#,
                    r#""notes":{notes},"parsed":null,"folder_checked":false,"sdk_api":"1.1"}}"#,
                ),
                line = dumps(&line.map_or(Value::Null, Value::from)),
                message = dumps(&Value::from(message)),
                notes = dumps(&notes),
            ),
            "manifest {source:?}",
        );
    }

    fn assert_line(source: &str, line: usize, reason: &str) {
        assert_refusal(
            source,
            Some(line),
            &format!("plugin.ini line {line}: {reason}"),
            &[],
        );
    }

    #[test]
    fn valid_kinds_preserve_key_order_and_byte_rules() {
        let native = concat!(
            "\u{feff}name = \"Sample;kept # remark\"\r\n",
            "\tx-later = scratch\r\n",
            "requires = sdk.read, probe_fast\r\n",
            "id = violet_probe\r\n",
            "author = Caf\u{e9}\r\n",
            "kind = native\r\n",
            "version = 2\r\n",
            "entry = sample.bin\r\n",
            "api = 1.1\r\n",
            "[ settings ] ; comment\r\n",
            "explain = string default \"a ; b # c\" label \"More # text\" help \"x ; y\" ; outside\r\n",
            "gate = bool default false\t# outside\r\n",
            "count = int min \"-9223372036854775808\" max +9223372036854775807 default 01\r\n",
            "weight = float min -1.2e0 max +2E+2 default -0.000\r\n",
            "mode = enum( slow , fast ) default \"fast\"\r\n",
            "[later] # outside\r\n",
            "this has no equals\r\n",
        );
        assert_eq!(
            dumps(&check_manifest(native, None)),
            concat!(
                r#"{"valid":true,"findings":[],"notes":["plugin.ini line 2: unknown key 'x-later' ignored (a later minor's)","#,
                r#""plugin.ini line 16: section '[later]' skipped (a later minor's)"],"#,
                r#""parsed":{"name":"\"Sample;kept","requires":["sdk.read","probe_fast"],"id":"violet_probe","#,
                r#""author":"Caf\u00e9","kind":"native","version":"2","entry":"sample.bin","api":"1.1","#,
                r#""settings":[{"name":"explain","type":"string"},{"name":"gate","type":"bool"},"#,
                r#"{"name":"count","type":"int"},{"name":"weight","type":"float"},{"name":"mode","type":"enum"}]},"#,
                r#""folder_checked":false,"sdk_api":"1.1"}"#,
            ),
        );
        assert_eq!(
            dumps(&check_manifest(LUA, None)),
            concat!(
                r#"{"valid":true,"findings":[],"notes":[],"parsed":{"kind":"lua","entry":"boot\u007f.lua","#,
                r#""name":"Left=Right","id":"lua_probe","api":"00001.00000","version":"0","requires":[],"settings":[]},"#,
                r#""folder_checked":false,"sdk_api":"1.1"}"#,
            ),
        );
        assert_eq!(
            dumps(&check_manifest(DATA, Some("catalog_sample"))),
            concat!(
                r#"{"valid":true,"findings":[],"notes":[],"parsed":{"id":"catalog_sample","name":"Catalog Sample","#,
                r#""version":"beta","api":"1.0","kind":"data","requires":[],"settings":[]},"folder_checked":true,"sdk_api":"1.1"}"#,
            ),
        );
    }

    #[test]
    fn folder_mismatch_leaves_the_parsed_manifest() {
        assert_eq!(
            dumps(&check_manifest(LUA, Some("Lua_Probe"))),
            concat!(
                r#"{"valid":false,"findings":[{"line":null,"message":"id 'lua_probe' does not match folder 'Lua_Probe'"}],"notes":[],"#,
                r#""parsed":{"kind":"lua","entry":"boot\u007f.lua","name":"Left=Right","id":"lua_probe","api":"00001.00000","#,
                r#""version":"0","requires":[],"settings":[]},"folder_checked":true,"sdk_api":"1.1"}"#,
            ),
        );
    }

    #[test]
    fn refusal_keeps_only_notes_before_the_first_failure() {
        assert_refusal(
            &format!("{BASE}later_key=future\n[branch]\nignored\n[settings]\nflags\n"),
            Some(11),
            "plugin.ini line 11: expected name = type ...",
            &[
                "plugin.ini line 7: unknown key 'later_key' ignored (a later minor's)",
                "plugin.ini line 8: section '[branch]' skipped (a later minor's)",
            ],
        );
        assert_refusal(
            "[future]\n[broken\n",
            Some(2),
            "plugin.ini line 2: a [section] line ends with ]",
            &["plugin.ini line 1: section '[future]' skipped (a later minor's)"],
        );
        assert_refusal(
            "[settings]\n[future]\n[ settings ]\n",
            Some(3),
            "plugin.ini line 3: duplicate section '[settings]'",
            &["plugin.ini line 2: section '[future]' skipped (a later minor's)"],
        );
        assert_refusal(
            &BASE.replacen("id", "\rid", 1),
            None,
            "plugin.ini: missing key 'id'",
            &["plugin.ini line 1: unknown key '\rid' ignored (a later minor's)"],
        );
    }

    #[test]
    fn size_is_measured_in_utf8_bytes_before_bom_stripping() {
        let exact = format!("\u{feff}{BASE}#{}", "x".repeat(16_384 - BASE.len() - 4));
        assert_eq!(dumps(&check_manifest(&exact, None)), BASE_VALID);
        let too_big = "plugin.ini: too big (over 16384 bytes)";
        assert_refusal(&(exact + "x"), None, too_big, &[]);
        assert_refusal(&format!("#{}", "\u{e9}".repeat(8192)), None, too_big, &[]);

        // The JSON codec accepts the surrogate escape and represents it as a string.
        let escaped = sco_pyjson::loads(br#""\ud800""#).expect("accepted surrogate escape");
        let unpaired = escaped.as_str().expect("surrogate string");
        assert_refusal(
            &format!("{BASE}{unpaired}"),
            None,
            "plugin.ini text has a lone surrogate; it is not UTF-8",
            &[],
        );
    }

    #[test]
    fn invalid_top_level_fields() {
        for (source, line, reason) in [
            ("stray\n", 1, "expected key = value"),
            ("id=x\nid=BAD\n", 2, "duplicate key 'id'"),
            ("id=Upper\n", 1, "id must be 1-31 of [a-z0-9_]"),
            ("id=host\n", 1, "id is reserved"),
            (
                "author=bad\x7fname\n",
                1,
                "author must be 1-63 printable characters",
            ),
            ("version=\n", 1, "version must be 1-31 printable characters"),
            ("api=1.65536\n", 1, "api must be <major>.<minor>"),
            ("kind=missing\n", 1, "kind must be native, lua or data"),
            (
                "entry=other/boot.lua\n",
                1,
                "entry must be a file name in the plugin folder",
            ),
            (
                "requires=a..b\n",
                1,
                "requires must be a comma list of capability names",
            ),
            (
                "requires=a.b, a.b\n",
                1,
                "requires lists a capability twice",
            ),
            (
                concat!(
                    "requires=cap_0,cap_1,cap_2,cap_3,cap_4,cap_5,cap_6,cap_7,cap_8,",
                    "cap_9,cap_10,cap_11,cap_12,cap_13,cap_14,cap_15,cap_16\n",
                ),
                1,
                "requires lists more than 16 capabilities",
            ),
        ] {
            assert_line(source, line, reason);
        }
        assert_line(
            &format!("name={}\n", "\u{e9}".repeat(32)),
            1,
            "name must be 1-63 printable characters",
        );
    }

    #[test]
    fn missing_fields_and_post_parse_refusals() {
        for key in ["id", "name", "version", "api", "kind", "entry"] {
            let prefix = format!("{key} ");
            let source: String = BASE
                .lines()
                .filter(|line| !line.starts_with(&prefix))
                .flat_map(|line| [line, "\n"])
                .collect();
            assert_refusal(
                &source,
                None,
                &format!("plugin.ini: missing key '{key}'"),
                &[],
            );
        }
        for (source, reason) in [
            (
                DATA.replace("[settings]", "entry=unused.bin\n[settings]") + "x = bool\n",
                "plugin.ini: a data pack has no entry",
            ),
            (
                format!("{DATA}x = bool\n"),
                "plugin.ini: a data pack has no settings",
            ),
            (
                format!("{BASE}requires=example\n"),
                "plugin.ini: requires 'example' names the plugin itself (a requires cycle)",
            ),
            (
                BASE.replace("1.1", "2.0") + "requires=example.more\n",
                "plugin.ini: requires 'example.more' names the plugin itself (a requires cycle)",
            ),
            (
                BASE.replace("1.1", "00001.00002"),
                "plugin.ini: api 00001.00002, but this SDK is 1.1",
            ),
        ] {
            assert_refusal(&source, None, reason, &[]);
        }
    }

    #[test]
    fn settings_report_the_first_declaration_failure() {
        let prefix = format!("{BASE}[settings]\n");
        assert_line(&format!("{prefix}probe\n"), 8, "expected name = type ...");
        assert_line(
            &format!("{prefix}Bad = bool\n"),
            8,
            "setting name must be 1-31 of [a-z0-9_]",
        );
        assert_line(
            &format!("{prefix}probe = bool\nprobe = whatever\n"),
            9,
            "setting 'probe': declared twice",
        );
        let mut many = prefix.clone();
        for index in 0..32 {
            // Formatting into a String cannot fail.
            writeln!(&mut many, "s_{index} = bool").expect("string write");
        }
        many.push_str("overflow = bool\n");
        assert_line(&many, 40, "setting 'overflow': more than 32 settings");

        let quote = "a quote is not closed, or not at the start of a value";
        let missing_type = "missing type (bool, int, float, string or enum(a,b,c))";
        for (setting, reason) in [
            ("enum(a,b", "enum( needs a closing )"),
            ("enum(a,b)default a", "expected a space after the type"),
            ("\"bool\"", missing_type),
            ("bo\"ol", missing_type),
            ("", missing_type),
            (
                "unknown",
                "type must be bool, int, float, string or enum(a,b,c)",
            ),
            (
                "enum(a, B)",
                "enum choices are a comma list of 1-31 of [a-z0-9_]",
            ),
            (
                "enum()",
                "enum choices are a comma list of 1-31 of [a-z0-9_]",
            ),
            ("enum(a, a)", "enum lists a choice twice"),
            (
                "enum(c0,c1,c2,c3,c4,c5,c6,c7,c8,c9,c10,c11,c12,c13,c14,c15,c16)",
                "enum lists more than 16 choices",
            ),
            (
                "int tax 1",
                "unknown field 'tax' (default, min, max, label, help)",
            ),
            (
                "int \"label\" nope",
                "unknown field 'label' (default, min, max, label, help)",
            ),
            ("int max 5 max", "field 'max' given twice"),
            ("int default # ignored", "field 'default' needs a value"),
            ("string default \"unfinished", quote),
            ("string default un\"quoted", quote),
            ("string default \"fine\"extra", quote),
            (
                "bool min nan default wrong",
                "min and max apply to int and float only",
            ),
            (
                "int max wrong min +9223372036854775808",
                "min '+9223372036854775808' is not an integer",
            ),
            ("float min 0 max 1e309", "max '1e309' is not a number"),
            ("int max +01 min +02 label \"\"", "min +02 is above max +01"),
            (
                "string help \"\" label \"\"",
                "label must be 1-63 printable characters",
            ),
            (
                "string default forbidden help \"\"",
                "help must be 1-255 printable characters",
            ),
            ("bool default TRUE", "default 'TRUE' is not true or false"),
            (
                "int default 00000000000000000000",
                "default '00000000000000000000' is not an integer",
            ),
            ("float default .5", "default '.5' is not a number"),
            ("int min +001 default -0", "default 0 is below min 1"),
            ("int max -02 default -1", "default -1 is above max -2"),
            (
                "float min 0.1 default -0.0",
                "default -0 is below min 0.10000000000000001",
            ),
            (
                "float max 1e-5 default 0.00010000000000000002",
                "default 0.00010000000000000002 is above max 1.0000000000000001e-05",
            ),
            (
                "string default \"hello\x7f\"",
                "default a string is at most 255 printable characters",
            ),
            (
                "enum(a, b) default \"other choice\"",
                "default 'other choice' is not one of a, b",
            ),
        ] {
            assert_line(
                &format!("{prefix}probe = {setting}\n"),
                8,
                &format!("setting 'probe': {reason}"),
            );
        }
    }

    #[test]
    fn number_grammars_match_the_reference() {
        for (source, expected) in [
            ("01", Some(1)),
            ("+01", Some(1)),
            ("-0", Some(0)),
            ("-9223372036854775808", Some(i64::MIN)),
            ("9223372036854775807", Some(i64::MAX)),
            ("-9223372036854775809", None),
            ("+9223372036854775808", None),
            ("00000000000000000000", None),
            ("1_0", None),
            ("\t1", None),
            ("+", None),
            ("1\r", None),
        ] {
            assert_eq!(parse_i64(source.as_bytes()), expected, "{source:?}");
        }

        for (source, expected) in [
            ("+01.0e-0002", Some(0.01_f64)),
            ("-0e999", Some(-0.0)),
            ("1e-999", Some(0.0)),
            ("1e999", None),
            (".5", None),
            ("1.", None),
            ("1e", None),
            ("1e+", None),
            ("nan", None),
            ("0x0.2p4", None),
            (" 1", None),
            ("1_0", None),
        ] {
            assert_eq!(
                parse_f64(source.as_bytes()).map(f64::to_bits),
                expected.map(f64::to_bits),
                "{source:?}",
            );
        }
        let zeros = [b'0'; 65];
        assert_eq!(parse_f64(&zeros[..64]), Some(0.0));
        assert_eq!(parse_f64(&zeros), None);
    }

    #[test]
    fn general17_matches_python_percent_format() {
        for (source, expected) in [
            ("0", "0"),
            ("-0", "-0"),
            ("0.1", "0.10000000000000001"),
            ("-0.3", "-0.29999999999999999"),
            ("0.0001", "0.0001"),
            ("0.00009999999999999999", "9.9999999999999991e-05"),
            ("0.00001", "1.0000000000000001e-05"),
            ("1e-9", "1.0000000000000001e-09"),
            ("5e-324", "4.9406564584124654e-324"),
            ("2.225073858507201e-308", "2.2250738585072009e-308"),
            ("2.2250738585072014e-308", "2.2250738585072014e-308"),
            ("1.7976931348623157e308", "1.7976931348623157e+308"),
            ("10000000000000000", "10000000000000000"),
            ("9999999999999998", "9999999999999998"),
            ("99999999999999999", "1e+17"),
            ("1000000000000000128", "1.0000000000000001e+18"),
            ("123456789012345.625", "123456789012345.62"),
            ("123456789012345.375", "123456789012345.38"),
            ("1234567890123458.75", "1234567890123458.8"),
            ("1.0000000000000002", "1.0000000000000002"),
            ("-1e-999", "-0"),
            ("100000.5", "100000.5"),
            ("1e100", "1e+100"),
        ] {
            // These fixtures are all finite values of the advertised float grammar.
            let number = parse_f64(source.as_bytes()).expect("valid sample float");
            assert_eq!(General17(number).to_string(), expected, "{source}");
        }
    }

    #[test]
    fn tool_separates_widget_shape_errors_from_findings() {
        let d = discovery(&catalogue_fixture(), None);
        let mut args = Map::new();
        args.insert("plugin_ini".to_owned(), Value::from(BASE));
        // Manifest text without widget arguments is an accepted tool call.
        let result = validate_manifest_and_widgets(&d, &args).expect("manifest-only result");
        let conclusions = concat!(
            r#"["Manifest rules are sco-plugin-check's read_manifest (the host's manifest.cpp and settings_ini.cpp): "#,
            r#"the reader stops at the first failure, so fix and re-check. It does not check that entry exists, "#,
            r#"that required capabilities have providers, or load the plugin.","Widget findings restate the sco_widgets.h "#,
            r#"invariants; the host refuses the whole panel at its first violation. Panel id/title, node_stride, size fields, "#,
            r#"pointer readability, renderer markup in labels and the game thread are not checked.","Pure validation of the "#,
            r#"supplied text: no file is read or written and nothing is executed."]"#,
        );
        assert_eq!(
            dumps(&result),
            format!(r#"{{"manifest":{BASE_VALID},"valid":true,"conclusions":{conclusions}}}"#,),
        );

        let bad_id = || object([("kind", Value::from("label")), ("id", Value::from(0))]);
        args.insert("plugin_ini".to_owned(), Value::from("stray\n"));
        args.insert("widgets".to_owned(), Value::Array(vec![bad_id()]));
        // Both semantic failures are findings, not schema errors.
        let result = validate_manifest_and_widgets(&d, &args).expect("ordinary findings");
        assert_eq!(
            dumps(&result),
            format!(
                concat!(
                    r#"{{"manifest":{{"valid":false,"findings":[{{"line":1,"message":"plugin.ini line 1: expected key = value"}}],"#,
                    r#""notes":[],"parsed":null,"folder_checked":false,"sdk_api":"1.1"}},"#,
                    r#""widgets":{{"valid":false,"node_count":1,"findings":[{{"node":0,"id":0,"result":"BAD_ARG","message":"id must be nonzero"}}]}},"#,
                    r#""valid":false,"conclusions":{conclusions}}}"#,
                ),
                conclusions = conclusions,
            ),
        );

        args.insert(
            "widgets".to_owned(),
            Value::Array(vec![bad_id(), object([("kind", Value::from("label"))])]),
        );
        assert_eq!(
            validate_manifest_and_widgets(&d, &args),
            Err(ToolError::new(
                "widgets[1] must be an object with kind and id and only advertised keys; consult tools/list inputSchema",
            )),
        );

        for (source, id, expected) in [
            (BASE, 0, [true, false, false]),
            ("stray\n", 1, [false, true, false]),
            (BASE, 1, [true, true, true]),
        ] {
            args.insert("plugin_ini".to_owned(), Value::from(source));
            let node = object([("kind", Value::from("label")), ("id", Value::from(id))]);
            args.insert("widgets".to_owned(), Value::Array(vec![node]));
            // All three calls have valid argument and widget shapes.
            let result = validate_manifest_and_widgets(&d, &args).expect("validation result");
            assert_eq!(
                [
                    result["manifest"]["valid"].as_bool(),
                    result["widgets"]["valid"].as_bool(),
                    result["valid"].as_bool(),
                ],
                expected.map(Some),
            );
        }
    }
}
