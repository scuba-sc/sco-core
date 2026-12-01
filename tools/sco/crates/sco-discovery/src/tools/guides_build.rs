// SPDX-License-Identifier: GPL-3.0-only
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io;
use std::path::Path;
use std::sync::LazyLock;

use regex::{Captures, Regex};
use sco_pyjson::{has_surrogate_stand_in, is_surrogate_stand_in};
use unicode_general_category::get_general_category;

use crate::core::{
    casefold, codepoint_len, codepoint_slice, is_word, lower, posix_suffix, push_disk_component,
    py_isspace, py_strip, python_os_error_class, read_example, read_example_bytes, Map, RootError,
    RootFs, Value,
};

pub const SOURCE_SHA256: &str = "ae08c08c527d146736d0d65fb94721db2172a736b15738cfc94a3a772c0905f6";
pub const ALLOWLIST: &str = "site/public-inputs.json";
pub const TEXT_LIMIT: usize = 4000;

const COMPONENTS: &str = "sdk/components.json";
const SDK_DOCS: &str = "sdk/docs/";
const MIB: usize = 1024 * 1024;
const MAX_DOC_BYTES: usize = 2 * MIB;
const MAX_COMPONENTS_BYTES: usize = 8 * MIB;
const GUIDE_URL_BASE: &str = "https://scuba-sc.github.io/sco-core/guides/";
const OPEN: char = '\u{e000}';
const CLOSE: char = '\u{e001}';

static HEADING: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^ {0,3}(#{1,6})(?:[ \t]+(.*?))?[ \t]*\z"));
static CLOSING_HASHES: LazyLock<Regex> = LazyLock::new(|| regex(r"(?:^|[ \t]+)#+[ \t]*\z"));
// Python's regex whitespace also includes the four information separators.
static TABLE_RULE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"^[\s\x1c-\x1f]*\|?[\s\x1c-\x1f]*:?-{2,}:?[\s\x1c-\x1f]*(?:\|[\s\x1c-\x1f]*:?-{2,}:?[\s\x1c-\x1f]*)*\|?[\s\x1c-\x1f]*\z",
    )
});
static QUOTE: LazyLock<Regex> = LazyLock::new(|| regex(r"^[\s\x1c-\x1f]*(?:>[\s\x1c-\x1f]?)+"));
static BACKTICKS: LazyLock<Regex> = LazyLock::new(|| regex(r"`+"));
static HELD_SPAN: LazyLock<Regex> = LazyLock::new(|| regex(r"\u{e000}([0-9]+)\u{e001}"));
static IMAGE: LazyLock<Regex> =
    LazyLock::new(|| regex(r#"!\[([^\]]*)\]\([^)\s\x1c-\x1f]*(?:[\s\x1c-\x1f]+"[^"]*")?\)"#));
static LINK: LazyLock<Regex> = LazyLock::new(|| {
    regex(r#"\[([^\]]*)\](?:\([^)\s\x1c-\x1f]*(?:[\s\x1c-\x1f]+"[^"]*")?\)|\[[^\]]*\])"#)
});
static AUTOLINK: LazyLock<Regex> =
    LazyLock::new(|| regex(r"<((?:https?|mailto):[^>\s\x1c-\x1f]+)>"));
// Python's IGNORECASE matches both dotted and dotless I for an ASCII i.
static HTML_TAG: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"(?i)</?(?:a|b|br|code|deta[iİı]ls|d[iİı]v|em|[iİı]|[iİı]mg|kbd|l[iİı]|ol|",
        r"p|span|strong|sub|summary|sup|table|tbody|td|th|thead|tr|ul)(?:[\s\x1c-\x1f][^<>]*)?/?>"
    ))
});
static ESCAPE: LazyLock<Regex> = LazyLock::new(|| regex(r"\\([\\`*_{}\[\]()#+\-.!|<>~])"));

fn regex(pattern: &str) -> Regex {
    // All callers pass valid, fixed guide patterns.
    Regex::new(pattern).expect("valid guide regex")
}

#[derive(Debug, PartialEq, Eq)]
pub enum BuildError {
    Os(&'static str),
    Other { class: &'static str, text: String },
}

fn guides_error(text: impl Into<String>) -> BuildError {
    BuildError::Other {
        class: "GuidesError",
        text: text.into(),
    }
}

fn require(condition: bool, message: impl FnOnce() -> String) -> Result<(), BuildError> {
    if condition {
        Ok(())
    } else {
        Err(guides_error(message()))
    }
}

fn guide_url(name: &str) -> Result<String, BuildError> {
    let Some(route) = name.strip_prefix("docs/") else {
        return Ok(name.to_owned());
    };
    let mut url = String::from(GUIDE_URL_BASE);
    // Public input names always end in .md; only that final suffix is removed.
    for part in route[..route.len() - ".md".len()].split('/') {
        let start = url.len();
        url.extend(
            lower(part).chars().filter(|&c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-')
            }),
        );
        require(url.len() > start, || {
            format!("input name has no routable slug: {name}")
        })?;
        url.push('/');
    }
    if url.ends_with("/index/") {
        url.truncate(url.len() - "index/".len());
    }
    Ok(url)
}

fn os_error(error: io::Error) -> BuildError {
    BuildError::Os(python_os_error_class(&error))
}

fn is_link_or_junction(path: &Path) -> bool {
    #[cfg(windows)]
    {
        // A name-surrogate reparse point can have another tag; read_link accepts
        // only symbolic links and mount points (junctions), even if dangling.
        path.is_symlink() && path.read_link().is_ok()
    }
    #[cfg(not(windows))]
    {
        path.is_symlink()
    }
}

fn check_disk_input(base: &Path, parts: &[&str], name: &str, what: &str) -> Result<(), BuildError> {
    let mut path = base.to_path_buf();
    for part in parts {
        // If a component cannot be encoded on this filesystem, Python's
        // is_symlink() and is_file() return false; the builder reports it missing.
        push_disk_component(&mut path, part)
            .map_err(|_| guides_error(format!("{what} missing: {name}")))?;
        require(!is_link_or_junction(&path), || {
            format!("{what} crosses a symlink or junction: {name}")
        })?;
    }
    require(path.is_file(), || format!("{what} missing: {name}"))?;

    // Enumerate spelling explicitly: resolving a Windows path can preserve an
    // incorrectly cased spelling. Only metadata is read here; RootFs reads bytes.
    // Only validated relative components have been appended to base.
    let requested = path.strip_prefix(base).expect("path was joined to base");
    let mut parent = base.to_path_buf();
    for part in requested {
        let mut exact = false;
        for entry in parent.read_dir().map_err(os_error)? {
            exact |= entry.map_err(os_error)?.file_name() == part;
        }
        require(exact, || {
            format!("{what} is not exactly beneath the root: {name}")
        })?;
        parent.push(part);
    }
    let base = base.canonicalize().map_err(os_error)?;
    let real = path.canonicalize().map_err(os_error)?;
    let exact = real
        .strip_prefix(base)
        .is_ok_and(|relative| relative.iter().eq(requested.iter()));
    require(exact, || {
        format!("{what} is not exactly beneath the root: {name}")
    })
}

fn contained<'a, T>(
    root: &'a dyn RootFs,
    name: &str,
    limit: usize,
    what: &str,
    read: impl FnOnce(&'a dyn RootFs, &[&str], usize) -> Result<T, RootError>,
) -> Result<T, BuildError> {
    let parts: Vec<_> = name.split('/').collect();
    let disk_path = root.path();
    if let Some(base) = disk_path {
        check_disk_input(base, &parts, name, what)?;
    }
    read(root, &parts, limit).map_err(|error| match error {
        RootError::Io(error) => {
            // MemoryRoot reports an absent path or non-directory parent at
            // read time, rather than at the disk check's is_file step.
            let class = python_os_error_class(&error);
            if disk_path.is_none() && matches!(class, "FileNotFoundError" | "NotADirectoryError") {
                guides_error(format!("{what} missing: {name}"))
            } else {
                BuildError::Os(class)
            }
        }
        RootError::Refused(error) => match error.0.as_str() {
            "Symlink example paths are refused" => {
                guides_error(format!("{what} crosses a symlink or junction: {name}"))
            }
            "Invalid repository-relative example path" | "Example must be a regular file" => {
                guides_error(format!("{what} missing: {name}"))
            }
            "Example escapes repository root"
            | "Example path must stay inside the repository root"
            | "Example changed while opening" => {
                guides_error(format!("{what} is not exactly beneath the root: {name}"))
            }
            reason if reason.starts_with("Example exceeds ") => {
                guides_error(format!("{what} over {} MiB: {name}", limit / MIB))
            }
            _ => BuildError::Other {
                class: "ToolError",
                text: error.0,
            },
        },
        RootError::UnicodeDecode(text) => BuildError::Other {
            class: "UnicodeDecodeError",
            text,
        },
        RootError::UnicodeEncode(text) => BuildError::Other {
            class: "UnicodeEncodeError",
            text,
        },
    })
}

fn json_input(root: &dyn RootFs, name: &str, limit: usize) -> Result<Value, BuildError> {
    let raw = contained(root, name, limit, name, read_example_bytes)?;
    sco_pyjson::loads(&raw).map_err(|error| {
        let class = error.python_class();
        if class == "RecursionError" {
            // The builder catches ValueError here, not RecursionError.
            BuildError::Other {
                class,
                text: error.message,
            }
        } else {
            guides_error(format!("{name} unreadable: {class}"))
        }
    })
}

fn public_name(name: &str) -> bool {
    if !(name.starts_with("docs/") || name.starts_with(SDK_DOCS))
        || name.split('/').any(|part| matches!(part, "" | "." | ".."))
        || name.contains(['\\', '%', '*', '?', ':'])
        || !name
            .rsplit_once('/')
            .is_some_and(|(_, file)| posix_suffix(file) == ".md")
    {
        return false;
    }
    let name = casefold(name);
    !name.starts_with("docs/legal/") && !name.starts_with("docs/design/")
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

fn sdk_guides(root: &dyn RootFs) -> Result<HashSet<String>, BuildError> {
    let mut data = json_input(root, COMPONENTS, MAX_COMPONENTS_BYTES)?;
    let components = data
        .get_mut("components")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| guides_error("invalid sdk/components.json"))?;
    let mut names = HashSet::new();
    for component in components {
        let Some(Value::String(source)) = component.get_mut("source").map(Value::take) else {
            continue;
        };
        if source.starts_with(SDK_DOCS)
            && source.ends_with(".md")
            && component.get("origin").and_then(Value::as_str) == Some("project-authored")
            && component.get("profiles").is_some_and(truthy)
        {
            require(public_name(&source), || {
                format!("not a public guide input: {source}")
            })?;
            names.insert(source);
        }
    }
    Ok(names)
}

fn allowed_inputs(root: &dyn RootFs) -> Result<Vec<String>, BuildError> {
    let mut data = json_input(root, ALLOWLIST, MAX_DOC_BYTES)?;
    let schema = data.get("schema_version");
    let schema_ok =
        matches!(schema, Some(Value::Bool(true))) || schema.and_then(Value::as_f64) == Some(1.0);
    let docs = data
        .get_mut("docs")
        .and_then(Value::as_array_mut)
        .filter(|_| schema_ok)
        .ok_or_else(|| guides_error("invalid public-input allowlist"))?;
    let invalid_paths = || guides_error("allowlist must contain unique explicit paths");
    let mut names = std::mem::take(docs)
        .into_iter()
        .map(|doc| match doc {
            Value::String(name) => Some(name),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
        .filter(|names| !names.is_empty())
        .ok_or_else(invalid_paths)?;
    let mut seen = HashSet::with_capacity(names.len());
    if !names.iter().all(|name| seen.insert(name.as_str())) {
        return Err(invalid_paths());
    }
    for name in &names {
        require(public_name(name), || {
            format!("not a public guide input: {name}")
        })?;
    }
    sort_names(&mut names);
    Ok(names)
}

fn sort_names(names: &mut [String]) {
    if names.iter().any(|name| has_surrogate_stand_in(name)) {
        // Encoded surrogate units sort in their original place, between U+D7FF
        // and U+E000. Within each range UTF-8 retains code-point order.
        let key = |c| {
            let range = if c < '\u{e000}' {
                0
            } else if is_surrogate_stand_in(c) {
                1
            } else {
                2
            };
            (range, c)
        };
        names.sort_unstable_by(|a, b| a.chars().map(key).cmp(b.chars().map(key)));
    } else {
        names.sort_unstable();
    }
}

fn inputs(root: &dyn RootFs) -> Result<Vec<String>, BuildError> {
    let mut names = allowed_inputs(root)?;
    let additional = sdk_guides(root)?;
    if !additional.is_empty() {
        names.extend(additional);
        sort_names(&mut names);
        names.dedup();
    }
    Ok(names)
}

fn read_doc<'a>(root: &'a dyn RootFs, name: &str) -> Result<Cow<'a, str>, BuildError> {
    let text =
        contained(root, name, MAX_DOC_BYTES, "guide input", read_example).map_err(|error| {
            match error {
                BuildError::Other {
                    class: "UnicodeDecodeError",
                    ..
                } => guides_error(format!("guide input is not UTF-8: {name}")),
                other => other,
            }
        })?;
    Ok(match text {
        Cow::Borrowed(text) => Cow::Borrowed(text.strip_prefix('\u{feff}').unwrap_or(text)),
        Cow::Owned(mut text) => {
            if text.starts_with('\u{feff}') {
                drop(text.drain(..'\u{feff}'.len_utf8()));
            }
            Cow::Owned(text)
        }
    })
}

fn code_spans(text: &str) -> impl Iterator<Item = (usize, usize, &str)> {
    let mut runs: Vec<_> = BACKTICKS
        .find_iter(text)
        .map(|m| (m.start(), m.end(), 0))
        .collect();
    let mut longest = 0;
    for (start, end, later) in runs.iter_mut().rev() {
        *later = longest;
        longest = longest.max(*end - *start);
    }
    let mut run = 0;
    std::iter::from_fn(move || {
        let (start, end, later) = *runs.get(run)?;
        let length = end - start;
        // (`+)(.+?)\1 chooses a greedy opener and the earliest closer that
        // leaves at least one code point between them, even in the same run.
        let same_run = (length - 1) / 2;
        let width = length.min(same_run.max(later));
        if width == 0 {
            return None;
        }
        let close = if width <= same_run {
            start + width + 1
        } else {
            run += 1;
            // A later run of at least this width exists by construction.
            while runs[run].1 - runs[run].0 < width {
                run += 1;
            }
            runs[run].0
        };
        let next = close + width;
        if next == runs[run].1 {
            run += 1;
        } else {
            runs[run].0 = next;
        }
        Some((start, next, &text[start + width..close]))
    })
}

fn rewrite(text: &mut Cow<'_, str>, replace: impl for<'a> FnOnce(&'a str) -> Cow<'a, str>) {
    if let Cow::Owned(replaced) = replace(text) {
        *text = Cow::Owned(replaced);
    }
}

fn inline_text(mut text: Cow<'_, str>) -> Cow<'_, str> {
    if text.contains([OPEN, CLOSE]) {
        text.to_mut().retain(|c| c != OPEN && c != CLOSE);
    }
    let mut spans = code_spans(&text).peekable();
    if spans.peek().is_none() {
        drop(spans);
        return prose(text);
    }
    let mut bodies = Vec::new();
    let mut masked = String::new();
    let mut tail = 0;
    for (start, end, body) in spans {
        masked.push_str(&text[tail..start]);
        // Formatting into a String cannot fail.
        write!(masked, "{OPEN}{}{CLOSE}", bodies.len()).expect("writing into a String");
        let trimmed = py_strip(body);
        bodies.push(if trimmed.is_empty() { body } else { trimmed });
        tail = end;
    }
    masked.push_str(&text[tail..]);
    let masked = prose(Cow::Owned(masked));
    let restored = HELD_SPAN.replace_all(&masked, |m: &Captures<'_>| {
        // The original markers were stripped; all remaining indices came from bodies.len().
        let index = m[1].parse::<usize>().expect("generated code-span index");
        bodies[index]
    });
    match restored {
        Cow::Owned(text) => Cow::Owned(text),
        Cow::Borrowed(_) => masked,
    }
}

fn prose(mut text: Cow<'_, str>) -> Cow<'_, str> {
    for pattern in [&*IMAGE, &*LINK, &*AUTOLINK] {
        rewrite(&mut text, |line| pattern.replace_all(line, "$1"));
    }
    rewrite(&mut text, |line| {
        HTML_TAG.replace_all(line, |m: &Captures<'_>| {
            if m[0]
                .get(..3)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("<br"))
            {
                " "
            } else {
                ""
            }
        })
    });
    rewrite(&mut text, |line| doubled_markup(line, ["**", "__"]));
    rewrite(&mut text, |line| doubled_markup(line, ["~~"]));
    rewrite(&mut text, emphasis);
    rewrite(&mut text, |line| ESCAPE.replace_all(line, "$1"));
    text
}

fn replace_matches<'a>(
    text: &'a str,
    mut matches: impl Iterator<Item = (usize, usize, &'a str)>,
) -> Cow<'a, str> {
    let Some(first) = matches.next() else {
        return Cow::Borrowed(text);
    };
    let mut out = String::with_capacity(text.len());
    let mut tail = 0;
    for (start, end, body) in std::iter::once(first).chain(matches) {
        out.push_str(&text[tail..start]);
        out.push_str(body);
        tail = end;
    }
    out.push_str(&text[tail..]);
    Cow::Owned(out)
}

fn closing_delimiter(text: &str, mut cursor: usize, marker: &str) -> Option<usize> {
    while let Some(offset) = text[cursor..].find(marker) {
        let close = cursor + offset;
        if !text[..close].ends_with(py_isspace) {
            return Some(close);
        }
        // A doubled delimiter can overlap the previous candidate.
        cursor = close + 1;
    }
    None
}

fn doubled_markup<'a, const N: usize>(text: &'a str, markers: [&str; N]) -> Cow<'a, str> {
    let mut tail = 0;
    let mut exhausted = [false; N];
    let matches = text
        .as_bytes()
        .windows(2)
        .enumerate()
        .filter_map(|(start, pair)| {
            if start < tail || pair[0] != pair[1] {
                return None;
            }
            let (slot, &marker) = markers
                .iter()
                .enumerate()
                .find(|(slot, marker)| !exhausted[*slot] && marker.as_bytes() == pair)?;
            let body = start + 2;
            let first = text[body..].chars().next().filter(|&c| !py_isspace(c))?;
            let Some(close) = closing_delimiter(text, body + first.len_utf8(), marker) else {
                // No valid closer exists after this point for later openers either.
                exhausted[slot] = true;
                return None;
            };
            tail = close + 2;
            Some((start, tail, &text[body..close]))
        });
    replace_matches(text, matches)
}

fn emphasis(text: &str) -> Cow<'_, str> {
    let mut stars = text.match_indices('*').peekable();
    let word_or_star = |c| c == '*' || is_word(c);
    let matches = std::iter::from_fn(|| {
        while let Some((start, _)) = stars.next() {
            // [^*]+? can only close at the next asterisk.
            let &(close, _) = stars.peek()?;
            let body = &text[start + 1..close];
            if body.is_empty()
                || body.starts_with(py_isspace)
                || body.ends_with(py_isspace)
                || text[..start].ends_with(word_or_star)
                || text[close + 1..].starts_with(word_or_star)
            {
                continue;
            }
            let _ = stars.next();
            return Some((start, close + 1, body));
        }
        None
    });
    replace_matches(text, matches)
}

#[derive(PartialEq, Eq)]
enum LineKind {
    Markdown,
    Table,
    Code,
}

type BodyLine<'a> = (LineKind, Cow<'a, str>);

fn body_line(line: Cow<'_, str>) -> Option<BodyLine<'_>> {
    if line.contains('-') && line.contains('|') && TABLE_RULE.is_match(&line) {
        return None;
    }
    let stripped = py_strip(&line);
    if stripped.len() > 1 && stripped.starts_with('|') && stripped.ends_with('|') {
        let cells = &stripped[1..stripped.len() - 1];
        let separators = cells
            .match_indices('|')
            .map(|(i, _)| i)
            .filter(|&i| i == 0 || cells.as_bytes()[i - 1] != b'\\');
        let mut row = String::new();
        let mut start = 0;
        for end in separators.chain(std::iter::once(cells.len())) {
            if start != 0 {
                row.push_str(" | ");
            }
            row.push_str(&inline_text(Cow::Borrowed(py_strip(&cells[start..end]))));
            start = end + 1;
        }
        return Some((LineKind::Table, Cow::Owned(row)));
    }
    let start = if stripped.starts_with('>') {
        QUOTE.find(&line).map_or(0, |matched| matched.end())
    } else {
        0
    };
    let end = start + line[start..].trim_end_matches(py_isspace).len();
    let text = match line {
        Cow::Borrowed(line) => Cow::Borrowed(&line[start..end]),
        Cow::Owned(mut line) => {
            line.truncate(end);
            if start != 0 {
                drop(line.drain(..start));
            }
            Cow::Owned(line)
        }
    };
    Some((LineKind::Markdown, text))
}

fn paragraph_line(line: &BodyLine<'_>) -> bool {
    // body_line has already trimmed trailing whitespace from Markdown lines.
    line.0 == LineKind::Markdown && !line.1.is_empty()
}

fn render<'a>(items: &'a [BodyLine<'a>]) -> impl Iterator<Item = Cow<'a, str>> {
    items
        .chunk_by(|a, b| paragraph_line(a) && paragraph_line(b))
        .map(|block| {
            if let [line] = block {
                let text = Cow::Borrowed(line.1.as_ref());
                return if paragraph_line(line) {
                    inline_text(text)
                } else {
                    text
                };
            }
            let mut paragraph = String::new();
            for (i, (_, text)) in block.iter().enumerate() {
                if i != 0 {
                    paragraph.push('\n');
                }
                paragraph.push_str(text);
            }
            inline_text(Cow::Owned(paragraph))
        })
}

fn tidy<'a>(blocks: impl Iterator<Item = Cow<'a, str>>) -> String {
    let mut text = String::new();
    let mut blank = false;
    for block in blocks {
        for line in block.split('\n') {
            let line = line.trim_end_matches(py_isspace);
            if line.is_empty() {
                blank = true;
            } else {
                if text.is_empty() {
                    text.push_str(line.trim_start_matches(py_isspace));
                } else {
                    text.push('\n');
                    if blank {
                        text.push('\n');
                    }
                    text.push_str(line);
                }
                blank = false;
            }
        }
    }
    text
}

fn slug(text: &str) -> String {
    let mut slug = lower(text);
    slug.retain(|c| {
        matches!(c, '-' | '_' | ' ')
            || matches!(
                get_general_category(c).abbreviation().as_bytes()[0],
                b'L' | b'N' | b'M'
            )
    });
    if !slug.contains(' ') {
        return slug;
    }
    let mut bytes = slug.into_bytes();
    for byte in &mut bytes {
        if *byte == b' ' {
            *byte = b'-';
        }
    }
    // Replacing a single-byte ASCII character with another preserves UTF-8.
    String::from_utf8(bytes).expect("valid slug UTF-8")
}

fn unique_slug(text: &str, occurrences: &mut HashMap<String, usize>) -> String {
    let mut base = slug(text);
    if base.is_empty() {
        base.push_str("section");
    }
    let Some(&previous) = occurrences.get(&base) else {
        occurrences.insert(base.clone(), 0);
        return base;
    };
    let mut count = previous;
    let result = loop {
        count += 1;
        let candidate = format!("{base}-{count}");
        if !occurrences.contains_key(&candidate) {
            break candidate;
        }
    };
    occurrences.insert(base, count);
    occurrences.insert(result.clone(), 0);
    result
}

fn bounded(mut text: String) -> (String, bool) {
    if text.len() <= TEXT_LIMIT {
        return (text, false);
    }
    let cut = codepoint_slice(&text, 0, TEXT_LIMIT);
    if cut.len() == text.len() {
        return (text, false);
    }
    let end = cut
        .rfind([' ', '\n'])
        .filter(|&space| codepoint_len(&cut[space..]) <= 200)
        .unwrap_or(cut.len());
    text.truncate(cut[..end].trim_end_matches(py_isspace).len());
    (text, true)
}

fn strip_comments(line: &str) -> (Cow<'_, str>, bool) {
    let Some(first) = line.find("<!--") else {
        return (Cow::Borrowed(line), false);
    };
    let mut spans = code_spans(line).peekable();
    // Comment markers cannot straddle a code-span boundary, which is a backtick.
    let mut find_visible = |mut from: usize, marker: &str| {
        while let Some(offset) = line[from..].find(marker) {
            let at = from + offset;
            while spans.peek().is_some_and(|&(_, end, _)| end <= at) {
                let _ = spans.next();
            }
            match spans.peek() {
                Some(&(start, end, _)) if start <= at => from = end,
                _ => return Some(at),
            }
        }
        None
    };
    let Some(mut start) = find_visible(first, "<!--") else {
        return (Cow::Borrowed(line), false);
    };
    let mut kept = String::new();
    let mut cursor = 0;
    loop {
        kept.push_str(&line[cursor..start]);
        let Some(end) = find_visible(start + 4, "-->") else {
            return (Cow::Owned(kept), true);
        };
        cursor = end + 3;
        let Some(next) = find_visible(cursor, "<!--") else {
            kept.push_str(&line[cursor..]);
            return (Cow::Owned(kept), false);
        };
        start = next;
    }
}

fn fence_run(line: &str) -> Option<(u8, usize, &str)> {
    let trimmed = line.trim_start_matches(' ');
    let marker = *trimmed.as_bytes().first()?;
    if line.len() - trimmed.len() > 3 || !matches!(marker, b'`' | b'~') {
        return None;
    }
    let width = trimmed.bytes().take_while(|&b| b == marker).count();
    (width >= 3).then(|| (marker, width, &trimmed[width..]))
}

struct Part<'a> {
    level: usize,
    heading: String,
    lines: Vec<BodyLine<'a>>,
}

fn doc_sections<'a>(name: &str, text: &'a str) -> Result<(String, Vec<Part<'a>>), BuildError> {
    let mut parts: Vec<Part<'_>> = Vec::new();
    let mut preamble = Vec::new();
    let mut comment = false;
    let mut fence = None;
    for mut line in text.split('\n') {
        if let Some((marker, width)) = fence {
            if fence_run(line).is_some_and(|(next, count, rest)| {
                next == marker && count >= width && py_strip(rest).is_empty()
            }) {
                fence = None;
            } else {
                parts
                    .last_mut()
                    .map_or(&mut preamble, |part| &mut part.lines)
                    .push((LineKind::Code, Cow::Borrowed(line)));
            }
            continue;
        }
        if comment {
            let Some((_, rest)) = line.split_once("-->") else {
                continue;
            };
            line = rest;
        }
        let (line, still_open) = strip_comments(line);
        comment = still_open;
        if let Some((marker, width, _)) = fence_run(&line) {
            fence = Some((marker, width));
            continue;
        }
        if let Some(heading) = HEADING.captures(&line) {
            let body = heading.get(2).map_or("", |m| m.as_str());
            let title = inline_text(CLOSING_HASHES.replace(body, ""));
            let title = py_strip(&title);
            if !title.is_empty() {
                parts.push(Part {
                    level: heading[1].len(),
                    heading: title.to_owned(),
                    lines: Vec::new(),
                });
                continue;
            }
        }
        if let Some(line) = body_line(line) {
            parts
                .last_mut()
                .map_or(&mut preamble, |part| &mut part.lines)
                .push(line);
        }
    }
    require(!comment, || format!("unterminated HTML comment: {name}"))?;
    require(!parts.is_empty(), || {
        format!("guide input has no heading: {name}")
    })?;
    if !tidy(render(&preamble)).is_empty() {
        preamble.push((LineKind::Markdown, Cow::Borrowed("")));
        preamble.append(&mut parts[0].lines);
        parts[0].lines = preamble;
    }
    let title = parts
        .iter()
        .find(|part| part.level == 1)
        .unwrap_or(&parts[0])
        .heading
        .clone();
    Ok((title, parts))
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect::<Map>(),
    )
}

pub fn sections(root: &dyn RootFs) -> Result<(Vec<Value>, Vec<Value>), BuildError> {
    let inputs = inputs(root)?;
    let mut docs = Vec::with_capacity(inputs.len());
    let mut sections = Vec::new();
    for name in inputs {
        let source = read_doc(root, &name)?;
        let (title, parts) = doc_sections(&name, &source)?;
        let url = guide_url(&name)?;
        let mut occurrences = HashMap::with_capacity(parts.len());
        let count = parts.len();
        for part in parts {
            let (text, truncated) = bounded(tidy(render(&part.lines)));
            let anchor = unique_slug(&part.heading, &mut occurrences);
            sections.push(object([
                ("doc", Value::from(name.as_str())),
                ("title", Value::from(title.as_str())),
                ("heading", Value::from(part.heading)),
                ("anchor", Value::from(anchor)),
                ("level", Value::from(part.level)),
                ("text", Value::from(text)),
                ("truncated", Value::from(truncated)),
                ("url", Value::from(url.as_str())),
            ]));
        }
        docs.push(object([
            ("doc", Value::from(name)),
            ("title", Value::from(title)),
            ("url", Value::from(url)),
            ("sections", Value::from(count)),
        ]));
    }
    Ok((docs, sections))
}

pub fn root_inputs(root: &dyn RootFs) -> Vec<String> {
    let Ok(names) = inputs(root) else {
        return Vec::new();
    };
    let mut files = Vec::with_capacity(2 + names.len());
    files.extend([ALLOWLIST.to_owned(), COMPONENTS.to_owned()]);
    files.extend(names);
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{sha256_hex, DiskRoot, MemoryRoot, MAX_EXAMPLE};

    #[test]
    fn reference_source_has_not_drifted() -> Result<(), RootError> {
        let root = DiskRoot::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../.."))?;
        let source = read_example(&root, &["tools", "sdk_guides.py"], MAX_EXAMPLE)?;
        assert_eq!(sha256_hex(source.as_bytes()), SOURCE_SHA256);
        Ok(())
    }

    const INDEX: &str = "docs/Route_É/index.md";
    const ADDITIONAL: &str = "sdk/docs/additional.md";
    const QUICK: &str = "sdk/docs/quick.md";
    const TITLE: &str = "İ É ΟΣ Ⅷ e\u{0301} ½ _ \u{1f6e0}";
    const ROUTE: &str = "https://scuba-sc.github.io/sco-core/guides/route_/";
    const MARKDOWN: &str = concat!(
        "\u{feff}Preamble with ` x *y* ` and <!-- inline --> a note.\r\n",
        "<!-- hidden\r## not a heading -->continued preamble.\r\n",
        "## Intro ### \t\n",
        "A **strong\nphrase**, __solid__, ~~gone~~ and *em*.\n",
        "[joined\nlink](/route) ![photo](pic \"title\") [ref][id] <https://one> <mailto:a@b>.\n",
        "<dİv>inside</dİv><BR />next <version> and \\*\n",
        "word*no*word, ** leading**, *tail *, **\u{1f}space** and [label](/two\u{1f}name).\n",
        "| Left | Right |\n|:---|---:|\n| a \\| b | `  *code*  ` |\n",
        " > > nested *quote*\n  >  > not nested\n",
        "Inline `é<!-- hidden opener -->` and <!-- `-->` ignored -->after.\n",
        "  ````lang\n# fenced heading\n```\n    <!-- literal   \n `````\t\n",
        "   ~~~lang\n## still code\n  ~~~\u{2003}\n",
        "# İ É ΟΣ Ⅷ e\u{0301} ½ _ \u{1f6e0}\n## ###\n",
        "## Intro-1\n## Intro\n## Intro\n## Intro-1\n## \u{1f6e0}\n## \u{2665}\n#### Attached###\n"
    );
    const FIRST_BODY: &str = concat!(
        "Preamble with x *y* and  a note.\n\ncontinued preamble.\n\n",
        "A strong\nphrase, solid, gone and em.\n",
        "joined\nlink photo ref https://one mailto:a@b.\n",
        "inside next <version> and *\n",
        "word*no*word, ** leading, *tail *, **\u{1f}space and [label](/two\u{1f}name).\n",
        "Left | Right\na | b | *code*\nnested quote\n > not nested\n",
        "Inline é<!-- hidden opener --> and after.\n# fenced heading\n```\n",
        "    <!-- literal\n## still code"
    );
    static MARKUP_FILES: &[(&str, &[u8])] = &[
        (
            ALLOWLIST,
            br#"{"schema_version":true,"docs":["docs/Route_\u00c9/index.md","sdk/docs/quick.md"]}"#,
        ),
        (
            COMPONENTS,
            concat!(
                r#"{"components":[null,"#,
                r#"{"source":"sdk/docs/quick.md","origin":"project-authored","profiles":["tiny"]},"#,
                r#"{"source":"sdk/docs/additional.md","origin":"project-authored","profiles":{"tiny":0}},"#,
                r#"{"source":"sdk/docs/retired.md","origin":"project-authored","profiles":0},"#,
                r#"{"source":"sdk/docs/foreign.md","origin":"external","profiles":["tiny"]}]}"#
            )
            .as_bytes(),
        ),
        (INDEX, MARKDOWN.as_bytes()),
        (QUICK, b"# Intro\n\nPunctuation \\! and ```x``.\n\n~~~\nStill in code\n"),
        (ADDITIONAL, b"## Intro\nNo H1 here.\n"),
    ];

    fn assert_order(value: &Value, keys: &[&str]) {
        assert!(
            value
                .as_object()
                .is_some_and(|map| map.keys().map(String::as_str).eq(keys.iter().copied())),
            "unexpected key order in {value}"
        );
    }

    fn assert_doc(value: &Value, name: &str, title: &str, url: &str, count: usize) {
        assert_order(value, &["doc", "title", "url", "sections"]);
        assert_eq!(value["doc"].as_str(), Some(name));
        assert_eq!(value["title"].as_str(), Some(title));
        assert_eq!(value["url"].as_str(), Some(url));
        assert_eq!(value["sections"], Value::from(count));
    }

    #[derive(Debug)]
    struct ExpectedSection<'a> {
        doc: &'a str,
        title: &'a str,
        heading: &'a str,
        anchor: &'a str,
        level: usize,
        text: &'a str,
        truncated: bool,
        url: &'a str,
    }

    fn assert_section(value: &Value, expected: ExpectedSection<'_>) {
        assert_order(
            value,
            &[
                "doc",
                "title",
                "heading",
                "anchor",
                "level",
                "text",
                "truncated",
                "url",
            ],
        );
        assert_eq!(value["doc"].as_str(), Some(expected.doc));
        assert_eq!(value["title"].as_str(), Some(expected.title));
        assert_eq!(value["heading"].as_str(), Some(expected.heading));
        assert_eq!(value["anchor"].as_str(), Some(expected.anchor));
        assert_eq!(value["level"], Value::from(expected.level));
        assert_eq!(value["text"].as_str(), Some(expected.text));
        assert_eq!(value["truncated"].as_bool(), Some(expected.truncated));
        assert_eq!(value["url"].as_str(), Some(expected.url));
    }

    #[test]
    fn renders_python_markdown_sections_and_indexes() -> Result<(), BuildError> {
        let root = MemoryRoot::new(MARKUP_FILES);
        assert_eq!(
            root_inputs(&root),
            [ALLOWLIST, COMPONENTS, INDEX, ADDITIONAL, QUICK].map(str::to_owned)
        );
        let (docs, sections) = sections(&root)?;
        assert_eq!(docs.len(), 3);
        assert_doc(&docs[0], INDEX, TITLE, ROUTE, 9);
        assert_doc(&docs[1], ADDITIONAL, "Intro", ADDITIONAL, 1);
        assert_doc(&docs[2], QUICK, "Intro", QUICK, 1);
        let expected = [
            ("Intro", "intro", 2, FIRST_BODY),
            (TITLE, "i\u{0307}-é-ος-ⅷ-e\u{0301}-½-_-", 1, "## ###"),
            ("Intro-1", "intro-1", 2, ""),
            ("Intro", "intro-2", 2, ""),
            ("Intro", "intro-3", 2, ""),
            ("Intro-1", "intro-1-1", 2, ""),
            ("\u{1f6e0}", "section", 2, ""),
            ("\u{2665}", "section-1", 2, ""),
            ("Attached###", "attached", 4, ""),
            ("Intro", "intro", 2, "No H1 here."),
            (
                "Intro",
                "intro",
                1,
                "Punctuation ! and `x.\n\nStill in code",
            ),
        ];
        assert_eq!(sections.len(), expected.len());
        for (i, (heading, anchor, level, text)) in expected.into_iter().enumerate() {
            let (doc, title, url) = match i {
                9 => (ADDITIONAL, "Intro", ADDITIONAL),
                10 => (QUICK, "Intro", QUICK),
                _ => (INDEX, TITLE, ROUTE),
            };
            assert_section(
                &sections[i],
                ExpectedSection {
                    doc,
                    title,
                    heading,
                    anchor,
                    level,
                    text,
                    truncated: false,
                    url,
                },
            );
        }
        Ok(())
    }

    #[test]
    fn inline_patterns_keep_python_backtracking_and_word_boundaries() {
        for (source, expected) in [
            ("`````", "`"),
            ("``a```b`c``", "abc``"),
            ("** x** **ok**", "** x** ok"),
            ("_**a**_ ___b___ ~~~c~~~", "_a_ _b_ ~c~"),
            (
                "*a*² *b*\u{0301} *c*_*d* ∙*e*∙",
                "*a*² b\u{0301} *c*_*d* ∙e∙",
            ),
            ("<İ>one</ı> <dİv\u{1f}attr>two</div>", "one two"),
        ] {
            assert_eq!(inline_text(Cow::Borrowed(source)), expected, "{source}");
        }
    }

    macro_rules! ten {
        ($text:expr) => {
            concat!($text, $text, $text, $text, $text, $text, $text, $text, $text, $text)
        };
    }

    const LONG: &str = concat!(
        "# Back Up\n",
        ten!(ten!(ten!("ééé"))),
        ten!(ten!("éééééééé")),
        " ",
        ten!(ten!("zzz")),
        "\n# Hard Cut\n",
        ten!(ten!(ten!("\u{1f642}\u{1f642}\u{1f642}\u{1f642}"))),
        "\u{1f642}",
        "\n# Exact\n",
        ten!(ten!(ten!("xxxx"))),
        "\n"
    );
    const NO_COMPONENTS: &[u8] = br#"{"components":[]}"#;
    static LONG_FILES: &[(&str, &[u8])] = &[
        (
            ALLOWLIST,
            br#"{"schema_version":1.0,"docs":["docs/long.md"]}"#,
        ),
        (COMPONENTS, NO_COMPONENTS),
        ("docs/long.md", LONG.as_bytes()),
    ];

    #[test]
    fn truncates_sections_at_python_codepoint_and_space_boundaries() -> Result<(), BuildError> {
        let (docs, sections) = sections(&MemoryRoot::new(LONG_FILES))?;
        let doc = "docs/long.md";
        let title = "Back Up";
        let url = "https://scuba-sc.github.io/sco-core/guides/long/";
        assert_eq!(docs.len(), 1);
        assert_doc(&docs[0], doc, title, url, 3);
        assert_eq!(sections.len(), 3);
        for (value, (heading, anchor, unit, size, truncated)) in sections.iter().zip([
            ("Back Up", "back-up", "é", 3800, true),
            ("Hard Cut", "hard-cut", "\u{1f642}", 4000, true),
            ("Exact", "exact", "x", 4000, false),
        ]) {
            assert_section(
                value,
                ExpectedSection {
                    doc,
                    title,
                    heading,
                    anchor,
                    level: 1,
                    text: &unit.repeat(size),
                    truncated,
                    url,
                },
            );
        }
        assert_eq!(
            bounded(format!("{}\n{}", "k".repeat(3799), "z".repeat(300))),
            (format!("{}\n{}", "k".repeat(3799), "z".repeat(200)), true)
        );
        assert_eq!(
            bounded(format!("{}\n{}", "k".repeat(3800), "z".repeat(300))),
            ("k".repeat(3800), true)
        );
        Ok(())
    }

    #[test]
    fn source_errors_follow_python_validation_order() {
        const VALID: &[u8] = br#"{"schema_version":1,"docs":["docs/example.md"]}"#;
        const EXAMPLE: &str = "docs/example.md";
        type Files = &'static [(&'static str, &'static [u8])];
        const OVERSIZED_INTEGER: Files = &[(
            ALLOWLIST,
            concat!(r#"{"unused":"#, ten!(ten!(ten!("11111"))), "}").as_bytes(),
        )];
        let cases: &[(Files, &str)] = &[
            (&[], "site/public-inputs.json missing: site/public-inputs.json"),
            (
                &[(ALLOWLIST, b"\xff")],
                "site/public-inputs.json unreadable: UnicodeDecodeError",
            ),
            (
                &[(ALLOWLIST, b"{]")],
                "site/public-inputs.json unreadable: JSONDecodeError",
            ),
            (
                OVERSIZED_INTEGER,
                "site/public-inputs.json unreadable: ValueError",
            ),
            (
                &[(ALLOWLIST, br#"{"schema_version":1,"docs":["other.md","other.md"]}"#)],
                "allowlist must contain unique explicit paths",
            ),
            (
                &[(ALLOWLIST, br#"{"schema_version":1,"docs":["docs/LeGaL/example.md"]}"#)],
                "not a public guide input: docs/LeGaL/example.md",
            ),
            (
                &[(ALLOWLIST, VALID)],
                "sdk/components.json missing: sdk/components.json",
            ),
            (
                &[(ALLOWLIST, VALID), (COMPONENTS, br#"{"components":null}"#)],
                "invalid sdk/components.json",
            ),
            (
                &[
                    (ALLOWLIST, VALID),
                    (COMPONENTS, br#"{"components":[{"source":"sdk/docs/../example.md","origin":"project-authored","profiles":1}]}"#),
                ],
                "not a public guide input: sdk/docs/../example.md",
            ),
            (
                &[(ALLOWLIST, VALID), (COMPONENTS, NO_COMPONENTS), ("docs", b"file")],
                "guide input missing: docs/example.md",
            ),
            (
                &[(ALLOWLIST, VALID), (COMPONENTS, NO_COMPONENTS), (EXAMPLE, b"\xef\xbb\xbf\xff")],
                "guide input is not UTF-8: docs/example.md",
            ),
            (
                &[(ALLOWLIST, VALID), (COMPONENTS, NO_COMPONENTS), (EXAMPLE, b"# ###\nText")],
                "guide input has no heading: docs/example.md",
            ),
            (
                &[
                    (ALLOWLIST, VALID),
                    (COMPONENTS, NO_COMPONENTS),
                    (EXAMPLE, b"# Visible\n<!-- open\n## Ignored"),
                ],
                "unterminated HTML comment: docs/example.md",
            ),
            (
                &[
                    (ALLOWLIST, br#"{"schema_version":1,"docs":["docs/\u00e9.md"]}"#),
                    (COMPONENTS, NO_COMPONENTS),
                    ("docs/é.md", b"# A"),
                ],
                "input name has no routable slug: docs/é.md",
            ),
        ];
        for &(files, expected) in cases {
            assert_eq!(
                sections(&MemoryRoot::new(files)),
                Err(BuildError::Other {
                    class: "GuidesError",
                    text: expected.to_owned()
                })
            );
        }
        assert!(root_inputs(&MemoryRoot::new(&[])).is_empty());
    }

    #[test]
    fn input_order_uses_python_code_points_for_surrogate_names() {
        static FILES: &[(&str, &[u8])] = &[
            (
                ALLOWLIST,
                br#"{"schema_version":1,"docs":["docs/\ue000.md","docs/\ud800.md","docs/\ud7ff.md"]}"#,
            ),
            (COMPONENTS, NO_COMPONENTS),
        ];
        assert_eq!(
            root_inputs(&MemoryRoot::new(FILES)),
            [
                ALLOWLIST,
                COMPONENTS,
                "docs/\u{d7ff}.md",
                "docs/\u{10f800}.md",
                "docs/\u{e000}.md"
            ]
            .map(str::to_owned)
        );
    }
}
