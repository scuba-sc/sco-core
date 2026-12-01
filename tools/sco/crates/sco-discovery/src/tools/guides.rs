// SPDX-License-Identifier: GPL-3.0-only
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::ops::Bound::{Included, Unbounded};
use std::path::Path;
use std::sync::{Arc, OnceLock};

use crate::core::{
    casefold, codepoint_len, codepoint_slice, is_word, open_readonly, page, py_strip,
    python_os_error_class, read_bounded, read_example, round_digits, sha256_hex, split, Map,
    RootError, RootFs, ToolError, Value, MAX_EXAMPLE,
};
use crate::registry::{CatalogueSource, Discovery};

use super::guides_build::{self, BuildError};

const GUIDE_FILE: &str = "sdk-guides.json";
const DEFAULT_FILE_LABEL: &str = "sdk-guides.json beside the catalogue";
const BUILDER: &str = "tools/sdk_guides.py";
const BUILDER_PARTS: &[&str] = &["tools", "sdk_guides.py"];
const VERSION_PARTS: &[&str] = &["sdk", "VERSION"];
const MAX_GUIDES: usize = 16 * 1024 * 1024;
const SNIPPET_SIZE: usize = 320;

const GUIDE_KEYS: &[&str] = &[
    "schema_version",
    "sdk_version",
    "source_sha",
    "source",
    "text_limit",
    "docs",
    "sections",
];
const DOC_KEYS: &[&str] = &["doc", "title", "url", "sections"];
const SECTION_KEYS: &[&str] = &[
    "doc",
    "title",
    "heading",
    "anchor",
    "level",
    "text",
    "truncated",
    "url",
];
const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "do", "does", "for", "from", "how",
    "i", "in", "is", "it", "me", "my", "of", "on", "or", "should", "the", "this", "to", "what",
    "when", "where", "which", "why", "with", "you", "your",
];
const CONCLUSIONS: [&str; 4] = [
    "Sections are the Markdown guides listed in site/public-inputs.json and the SDK's shipped sdk/docs guides, as plain \
     text bounded to text_limit characters; a truncated section continues in the guide at url.",
    "anchor is the GitHub-style heading slug in the repository file; url is the docs-site page (or the repository path \
     for sdk/docs guides), whose heading anchors may differ.",
    "Ranking is whole-word term matching (a term of four or more characters also matches words it starts), heading and \
     title above body text, not semantic search.",
    "Guides are prose, not contract records (use get_symbol), and nothing in them is evidence that code ran in game.",
];

type GuideDocs = HashMap<String, HashMap<String, usize>>;

struct ParsedGuides {
    docs: GuideDocs,
    sections: Vec<Value>,
    source_sha: Value,
}

struct GuideData {
    docs: GuideDocs,
    sections: Vec<Value>,
    context: Value,
    words: OnceLock<Vec<SectionWords>>,
}

impl ParsedGuides {
    fn with_context(self, mode: &str, source: &str, sha_match: Value) -> GuideData {
        GuideData {
            docs: self.docs,
            sections: self.sections,
            context: object([
                ("mode", mode.into()),
                ("source", source.into()),
                ("source_sha", self.source_sha),
                ("matches_catalogue_source_sha", sha_match),
            ]),
            words: OnceLock::new(),
        }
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

fn text<'a>(record: &'a Value, key: &str) -> &'a str {
    // Used only for fields whose string shape has already been checked.
    record[key].as_str().expect("validated guide text")
}

fn exact_keys(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.len() == keys.len() && keys.iter().all(|&key| map.contains_key(key)))
}

fn bounded_text(value: &Value, limit: usize) -> bool {
    value
        .as_str()
        .is_some_and(|text| !py_strip(text).is_empty() && codepoint_len(text) <= limit)
}

fn bounded_list(value: &Value, limit: usize) -> Option<&[Value]> {
    value
        .as_array()
        .filter(|items| items.len() <= limit)
        .map(Vec::as_slice)
}

fn parse_guides(mut data: Value) -> Result<ParsedGuides, &'static str> {
    if !exact_keys(&data, GUIDE_KEYS) {
        return Err("unexpected top-level keys");
    }
    if data["schema_version"].as_u64() != Some(1) {
        return Err("unsupported schema_version; expected 1");
    }
    let source_sha = &data["source_sha"];
    if !source_sha.is_null()
        && !source_sha.as_str().is_some_and(|sha| {
            sha.len() == 40
                && sha
                    .bytes()
                    .all(|ch| ch.is_ascii_digit() || matches!(ch, b'a'..=b'f'))
        })
    {
        return Err("invalid source_sha");
    }
    if !bounded_text(&data["sdk_version"], 128)
        || data["source"].as_str() != Some("site/public-inputs.json")
    {
        return Err("invalid sdk_version or source");
    }
    let limit = match data["text_limit"].as_u64() {
        Some(limit @ 1..=65536) => limit as usize,
        _ => return Err("invalid text_limit"),
    };
    let docs = bounded_list(&data["docs"], 1024).ok_or("invalid docs or sections")?;
    let sections = bounded_list(&data["sections"], 20000).ok_or("invalid docs or sections")?;
    let mut index = GuideDocs::with_capacity(docs.len());
    for doc in docs {
        if !exact_keys(doc, DOC_KEYS)
            || !(doc["sections"].is_i64() || doc["sections"].is_u64())
            || !["doc", "title", "url"]
                .iter()
                .all(|&key| bounded_text(&doc[key], 512))
            || index
                .insert(text(doc, "doc").to_owned(), HashMap::new())
                .is_some()
        {
            return Err("invalid docs entry");
        }
    }
    for (order, section) in sections.iter().enumerate() {
        if !exact_keys(section, SECTION_KEYS) {
            return Err("section has unknown keys");
        }
        if !["doc", "title", "heading", "anchor", "url"]
            .iter()
            .all(|&key| bounded_text(&section[key], 512))
            || !section["text"]
                .as_str()
                .is_some_and(|text| codepoint_len(text) <= limit)
        {
            return Err("invalid section text");
        }
        if !matches!(section["level"].as_u64(), Some(1..=6)) || !section["truncated"].is_boolean() {
            return Err("invalid section level or truncated flag");
        }
        let by_anchor = index
            .get_mut(text(section, "doc"))
            .ok_or("duplicate or undeclared section")?;
        if by_anchor
            .insert(text(section, "anchor").to_owned(), order)
            .is_some()
        {
            return Err("duplicate or undeclared section");
        }
    }
    if docs
        .iter()
        .any(|doc| doc["sections"].as_u64() != Some(index[text(doc, "doc")].len() as u64))
    {
        return Err("docs section counts disagree with sections");
    }
    // The sections list passed the shape check; keep its original objects and order.
    let Value::Array(sections) = data["sections"].take() else {
        unreachable!("validated guide sections list");
    };
    Ok(ParsedGuides {
        docs: index,
        sections,
        source_sha: data["source_sha"].take(),
    })
}

fn unavailable(reason: impl std::fmt::Display) -> ToolError {
    ToolError::new(format!("SDK guides unavailable: {reason}"))
}

fn load_file_bytes(d: &Discovery, raw: &[u8], label: &str) -> Result<GuideData, ToolError> {
    if raw.len() > MAX_GUIDES {
        return Err(unavailable(format!("{label} exceeds 16 MiB")));
    }
    let data =
        sco_pyjson::loads(raw).map_err(|error| unavailable(format!("{label} refused: {error}")))?;
    let parsed =
        parse_guides(data).map_err(|reason| unavailable(format!("{label} refused: {reason}")))?;
    let sha_match = parsed.source_sha.as_str() == Some(d.catalogue().source_sha());
    Ok(parsed.with_context("file", label, sha_match.into()))
}

fn load_file(d: &Discovery, path: &Path, label: &str) -> Result<GuideData, ToolError> {
    let unreadable = |error: io::Error| {
        unavailable(format!(
            "{label} unreadable: {}",
            python_os_error_class(&error)
        ))
    };
    let file = open_readonly(path, false).map_err(unreadable)?;
    #[cfg(windows)]
    if !winapi_util::file::typ(&file).map_err(unreadable)?.is_disk() {
        return Err(unavailable(format!("{label} is not a regular file")));
    }
    let info = file.metadata().map_err(unreadable)?;
    if info.is_dir() {
        // On platforms where the open succeeds, Python's fdopen rejects a directory before fstat.
        return Err(unreadable(io::ErrorKind::IsADirectory.into()));
    }
    if !info.is_file() {
        return Err(unavailable(format!("{label} is not a regular file")));
    }
    let raw = read_bounded(file, info.len(), MAX_GUIDES).map_err(unreadable)?;
    load_file_bytes(d, &raw, label)
}

fn builder_os_error(class: &str) -> ToolError {
    unavailable(format!("{BUILDER} could not read its inputs: {class}"))
}

fn builder_failure(class: &str, message: &str) -> ToolError {
    unavailable(format!(
        "{BUILDER} failed: {class}: {}",
        codepoint_slice(message, 0, 300)
    ))
}

fn load_source(root: &dyn RootFs) -> Result<GuideData, ToolError> {
    let sha = read_example(root, BUILDER_PARTS, MAX_EXAMPLE)
        .map(|source| sha256_hex(source.as_bytes()))
        .map_err(|_| {
            unavailable(
                "tools/sdk_guides.py unavailable beneath --repo-root (missing, symlink, \
                 not a regular file or over 256 KiB), and no sdk-guides.json beside the catalogue",
            )
        })?;
    if sha != guides_build::SOURCE_SHA256 {
        return Err(unavailable(
            "tools/sdk_guides.py beneath --repo-root is not the revision sco reproduces \
             (sco does not execute Python; use tools/sco-core-mcp/server.py with this checkout), \
             and no sdk-guides.json beside the catalogue",
        ));
    }
    let (docs, sections) = guides_build::sections(root).map_err(|error| match error {
        BuildError::Os(class) => builder_os_error(class),
        BuildError::Other { class, text } => builder_failure(class, &text),
    })?;
    let sdk_version = read_example(root, VERSION_PARTS, MAX_EXAMPLE).map_err(|error| {
        if matches!(error, RootError::Io(_)) {
            builder_os_error(error.python_class())
        } else {
            builder_failure(error.python_class(), &error.to_string())
        }
    })?;
    let parsed = parse_guides(object([
        ("schema_version", 1.into()),
        ("sdk_version", py_strip(&sdk_version).into()),
        ("source_sha", Value::Null),
        ("source", guides_build::ALLOWLIST.into()),
        ("text_limit", guides_build::TEXT_LIMIT.into()),
        ("docs", Value::Array(docs)),
        ("sections", Value::Array(sections)),
    ]))
    .map_err(|reason| builder_failure("ValueError", reason))?;
    Ok(parsed.with_context(
        "source",
        "tools/sdk_guides.py beneath --repo-root, built in memory on first use",
        Value::Null,
    ))
}

fn load_guides(d: &Discovery) -> Result<GuideData, ToolError> {
    let explicit = d.options().guides.as_deref();
    let label = if explicit.is_some() {
        "--guides file"
    } else {
        DEFAULT_FILE_LABEL
    };
    // An empty flag selects the normal sibling but still requires it to load.
    if let Some(path) = explicit.filter(|path| !path.is_empty()) {
        return load_file(d, Path::new(path), label);
    }
    if let CatalogueSource::Bytes {
        guides: Some(bytes),
        ..
    } = &d.options().catalogue
    {
        return load_file_bytes(d, bytes, label);
    }
    if let Some(path) = d.catalogue().path() {
        let path = path.with_file_name(GUIDE_FILE);
        if explicit.is_some() || path.symlink_metadata().is_ok() {
            return load_file(d, &path, label);
        }
    } else if explicit.is_some() {
        return Err(unavailable("--guides file unreadable: FileNotFoundError"));
    }
    let root = d.root().ok_or_else(|| {
        unavailable(
            "no sdk-guides.json beside the catalogue and no --repo-root; build it with \
             tools/sdk_guides.py build, or use an SDK kit that ships it",
        )
    })?;
    load_source(root)
}

fn guide_data(d: &Discovery) -> Arc<Result<GuideData, ToolError>> {
    d.ext(load_guides)
}

struct Term<'a> {
    word: &'a str,
    len: usize,
}

// Tokenize already-casefolded text so both the query and the index can borrow its words.
fn guide_sequence(folded: &str) -> impl Iterator<Item = &str> {
    folded
        .split(|ch| !is_word(ch) && !matches!(ch, '.' | '+' | '#' | '-'))
        .map(|word| word.trim_matches(['.', '-']))
        .filter(|word| !word.is_empty())
}

fn guide_terms(folded: &str) -> Vec<Term<'_>> {
    let mut seen = HashSet::new();
    let mut terms: Vec<_> = guide_sequence(folded)
        .filter(|&word| seen.insert(word))
        .map(|word| Term {
            word,
            len: codepoint_len(word),
        })
        .collect();
    let kept = |term: &Term<'_>| STOPWORDS.binary_search(&term.word).is_err();
    if terms.iter().any(kept) {
        terms.retain(kept);
    }
    if terms.iter().any(|term| term.len > 1) {
        terms.retain(|term| term.len > 1);
    }
    terms
}

type WordCounts = BTreeMap<String, usize>;

struct WordIndex {
    counts: WordCounts,
    sequence: String,
}

fn add_word(counts: &mut WordCounts, word: &str) {
    if let Some(count) = counts.get_mut(word) {
        *count += 1;
    } else {
        counts.insert(word.to_owned(), 1);
    }
}

fn guide_index(fields: &[&str], keep_sequence: bool) -> WordIndex {
    let mut counts = WordCounts::new();
    let mut sequence = String::new();
    if keep_sequence {
        sequence.push(' ');
    }
    for field in fields {
        let folded = casefold(field);
        for word in guide_sequence(&folded) {
            add_word(&mut counts, word);
            if word.contains(['.', '-']) {
                for part in word.split(['.', '-']).filter(|part| !part.is_empty()) {
                    add_word(&mut counts, part);
                }
            }
            if keep_sequence {
                sequence.push_str(word);
                sequence.push(' ');
            }
        }
    }
    if sequence.len() == 1 {
        sequence.push(' ');
    }
    WordIndex { counts, sequence }
}

fn guide_hits(counts: &WordCounts, term: &Term<'_>) -> usize {
    if term.len < 4 {
        counts.get(term.word).copied().unwrap_or(0)
    } else {
        counts
            .range::<str, _>((Included(term.word), Unbounded))
            .take_while(|(word, _)| word.starts_with(term.word))
            .map(|(_, count)| count)
            .sum()
    }
}

struct SectionWords {
    heading: WordIndex,
    title: WordCounts,
    body: WordIndex,
}

impl SectionWords {
    fn new(section: &Value) -> Self {
        Self {
            heading: guide_index(&[text(section, "heading")], true),
            title: guide_index(&[text(section, "title"), text(section, "doc")], false).counts,
            body: guide_index(&[text(section, "text")], true),
        }
    }

    fn weight(&self, term: &Term<'_>) -> u8 {
        6 * u8::from(guide_hits(&self.heading.counts, term) > 0)
            + 3 * u8::from(guide_hits(&self.title, term) > 0)
            + guide_hits(&self.body.counts, term).min(5) as u8
    }
}

struct Hit {
    order: usize,
    matched: usize,
    score: f64,
}

fn weighted_score(weights: &[u8], rarity: &[f64]) -> f64 {
    // CPython's sum() for floats uses Neumaier compensation. All addends here are finite
    // and nonnegative, so comparing them needs neither an absolute value nor a NaN check.
    let mut sum = 0.0;
    let mut residual = 0.0;
    for (&weight, &factor) in weights.iter().zip(rarity) {
        let product = f64::from(weight) * factor;
        let total = sum + product;
        residual += if sum >= product {
            (sum - total) + product
        } else {
            (product - total) + sum
        };
        sum = total;
    }
    sum + residual
}

fn rank_guides(
    guides: &GuideData,
    terms: &[Term<'_>],
    doc: Option<&str>,
) -> Result<Vec<Hit>, ToolError> {
    let words = guides
        .words
        .get_or_init(|| guides.sections.iter().map(SectionWords::new).collect());
    let mut weights = Vec::with_capacity(words.len() * terms.len());
    let mut frequencies = vec![0_usize; terms.len()];
    for section in words {
        for (term, frequency) in terms.iter().zip(&mut frequencies) {
            let weight = section.weight(term);
            weights.push(weight);
            *frequency += usize::from(weight != 0);
        }
    }
    let rarity: Vec<_> = frequencies
        .into_iter()
        .map(|df| (1.0 + words.len() as f64 / df.max(1) as f64).ln())
        .collect();
    let phrase = (terms.len() > 1).then(|| {
        let mut phrase = String::from(" ");
        for term in terms {
            phrase.push_str(term.word);
            phrase.push(' ');
        }
        (phrase, rarity.iter().copied().fold(f64::INFINITY, f64::min))
    });
    let mut hits = Vec::new();
    for (order, (words, row)) in words
        .iter()
        .zip(weights.chunks_exact(terms.len()))
        .enumerate()
    {
        if doc.is_some_and(|doc| text(&guides.sections[order], "doc") != doc) {
            continue;
        }
        let matched = row.iter().filter(|&&weight| weight != 0).count();
        if matched == 0 {
            continue;
        }
        let mut score = weighted_score(row, &rarity);
        if let Some((phrase, factor)) = &phrase {
            let bonus = 8 * u8::from(words.heading.sequence.contains(phrase.as_str()))
                + 4 * u8::from(words.body.sequence.contains(phrase.as_str()));
            score += f64::from(bonus) * factor;
        }
        hits.push(Hit {
            order,
            matched,
            score: round_digits(score, 3)?,
        });
    }
    hits.sort_unstable_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.matched.cmp(&a.matched))
            .then_with(|| a.order.cmp(&b.order))
    });
    Ok(hits)
}

fn guide_snippet(text: &str, terms: &[Term<'_>]) -> String {
    let folded = casefold(text);
    let mut left_word = false;
    let position = folded.char_indices().position(|(byte, ch)| {
        let at_boundary = !left_word;
        left_word = is_word(ch);
        at_boundary
            && terms.iter().any(|term| {
                folded[byte..]
                    .strip_prefix(term.word)
                    .is_some_and(|tail| term.len >= 4 || !tail.chars().next().is_some_and(is_word))
            })
    });
    // The code-point position in the folded string is applied to the original text.
    let start = position.unwrap_or(0).saturating_sub(SNIPPET_SIZE / 4);
    let len = codepoint_len(text);
    let end = len.min(start + SNIPPET_SIZE);
    let mut snippet = String::new();
    if start != 0 {
        snippet.push_str("...");
    }
    for (index, word) in split(codepoint_slice(text, start, end)).enumerate() {
        if index != 0 {
            snippet.push(' ');
        }
        snippet.push_str(word);
    }
    if end < len {
        snippet.push_str("...");
    }
    snippet
}

fn unknown_doc(docs: &GuideDocs) -> ToolError {
    let mut names: Vec<_> = docs.keys().map(String::as_str).collect();
    // Surrogate stand-ins compare between the BMP code points on either side of the surrogate block.
    let order = |ch: char| {
        let group = if ch < '\u{e000}' {
            0
        } else if sco_pyjson::is_surrogate_stand_in(ch) {
            1
        } else {
            2
        };
        (group, ch)
    };
    names.sort_unstable_by(|a, b| a.chars().map(order).cmp(b.chars().map(order)));
    ToolError::new(format!("Unknown doc; known docs: {}", names.join(", ")))
}

fn search_row(section: &Value, hit: &Hit, terms: &[Term<'_>]) -> Value {
    object([
        ("doc", section["doc"].clone()),
        ("title", section["title"].clone()),
        ("heading", section["heading"].clone()),
        ("anchor", section["anchor"].clone()),
        ("level", section["level"].clone()),
        ("url", section["url"].clone()),
        ("matched_terms", hit.matched.into()),
        ("score", hit.score.into()),
        ("truncated", section["truncated"].clone()),
        (
            "snippet",
            guide_snippet(text(section, "text"), terms).into(),
        ),
    ])
}

fn argument<'a>(args: &'a Map, key: &str) -> &'a str {
    // The registry has checked required keys and argument types.
    args[key].as_str().expect("validated guide argument")
}

fn known_section<'a>(guides: &'a GuideData, doc: &str, anchor: &str) -> Option<&'a Value> {
    let order = guides.docs.get(doc)?.get(anchor)?;
    Some(&guides.sections[*order])
}

const UNKNOWN_SECTION: &str =
    "Unknown guide section; pass a doc and anchor that search_guides returned";

// The document and its load failure share the same first-use slot. Search initializes its word
// index separately, so section-only calls do not tokenize the document.
fn with_guides(
    d: &Discovery,
    handler: impl FnOnce(&GuideData) -> Result<Value, ToolError>,
) -> Result<Value, ToolError> {
    let loaded = guide_data(d);
    handler(loaded.as_ref().as_ref().map_err(Clone::clone)?)
}

pub fn search_guides(d: &Discovery, args: &Map) -> Result<Value, ToolError> {
    with_guides(d, |guides| {
        let doc = args.get("doc").and_then(Value::as_str);
        if doc.is_some_and(|doc| !guides.docs.contains_key(doc)) {
            return Err(unknown_doc(&guides.docs));
        }
        let folded = casefold(argument(args, "query"));
        let terms = guide_terms(&folded);
        if terms.is_empty() {
            return Err(ToolError::new("query has no searchable words"));
        }
        let hits = rank_guides(guides, &terms, doc)?;
        let page = page(args, 5, hits.len());
        let sections = hits[page.range]
            .iter()
            .map(|hit| search_row(&guides.sections[hit.order], hit, &terms))
            .collect();
        Ok(object([
            (
                "query_terms",
                Value::Array(terms.iter().map(|term| term.word.into()).collect()),
            ),
            ("sections", Value::Array(sections)),
            ("total_matches", hits.len().into()),
            ("limit", page.limit.into()),
            ("cursor", page.cursor.into()),
            (
                "next_cursor",
                page.next_cursor.map_or(Value::Null, Value::from),
            ),
            ("guides", guides.context.clone()),
            ("conclusions", CONCLUSIONS.into()),
        ]))
    })
}

pub fn get_guide_section(d: &Discovery, args: &Map) -> Result<Value, ToolError> {
    with_guides(d, |guides| {
        let section = known_section(guides, argument(args, "doc"), argument(args, "anchor"))
            .ok_or_else(|| ToolError::new(UNKNOWN_SECTION))?;
        Ok(object([
            ("section", section.clone()),
            ("guides", guides.context.clone()),
            ("conclusions", CONCLUSIONS.into()),
        ]))
    })
}

pub fn root_inputs(d: &Discovery) -> Vec<String> {
    let Some(root) = d.root() else {
        return Vec::new();
    };
    let mut inputs = vec![BUILDER.to_owned(), "sdk/VERSION".to_owned()];
    inputs.extend(guides_build::root_inputs(root));
    inputs
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::fs;

    use serde_json::json;

    use super::*;
    use crate::core::{DiskRoot, MemoryRoot};
    use crate::registry::{testing, Options, RpcError, StartupError};

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const FIXTURE: &[u8] = br#"{
        "schema_version":1,"sdk_version":"1.0.0","source_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "source":"site/public-inputs.json","text_limit":512,
        "docs":[
            {"doc":"docs/zinc.md","title":"Guide notes","url":"guide-notes","sections":4},
            {"doc":"docs/amber.md","title":"Guide notes","url":"guide-notes","sections":3},
            {"doc":"docs/empty.md","title":"Guide notes","url":"guide-notes","sections":0}
        ],
        "sections":[
            {"doc":"docs/zinc.md","title":"Badge","heading":"Grove Ember","anchor":"phrase","level":2,
             "text":"Grove ember glows. Ember.","truncated":false,"url":"guide-notes"},
            {"doc":"docs/amber.md","title":"Grove Kit","heading":"Grove","anchor":"prefix","level":2,
             "text":"grove-kit grovelet GROVE grove grove ember","truncated":false,"url":"guide-notes"},
            {"doc":"docs/amber.md","title":"Kit","heading":"Entry","anchor":"single","level":2,
             "text":"grove grove","truncated":false,"url":"guide-notes"},
            {"doc":"docs/zinc.md","title":"Badge","heading":"Notes","anchor":"z-first","level":2,
             "text":"An ember and a grove.","truncated":false,"url":"guide-notes"},
            {"doc":"docs/zinc.md","title":"Badge","heading":"Notes","anchor":"a-second","level":2,
             "text":"An ember and a grove.","truncated":false,"url":"guide-notes"},
            {"doc":"docs/amber.md","title":"Kit","heading":"Entry","anchor":"only-ember","level":2,
             "text":"ember.","truncated":false,"url":"guide-notes"},
            {"doc":"docs/zinc.md","title":"Badge","heading":"Spare","anchor":"spare","level":2,
             "text":"A zinger.","truncated":false,"url":"guide-notes"}
        ]
    }"#;

    fn embedded(guides: Cow<'static, [u8]>) -> CatalogueSource {
        CatalogueSource::Bytes {
            catalogue: Cow::Owned(sco_pyjson::dumps(&testing::catalogue_fixture()).into_bytes()),
            workflows: None,
            guides: Some(guides),
        }
    }

    fn open(
        catalogue: CatalogueSource,
        path: Option<String>,
        root: Option<Arc<dyn RootFs>>,
    ) -> Result<Discovery, StartupError> {
        Discovery::open(
            Options {
                catalogue,
                root,
                minimal_tools: false,
                workflows: None,
                guides: path,
            },
            &mut |line| panic!("unexpected startup warning: {line}"),
        )
    }

    fn call(d: &Discovery, name: &str, arguments: Value) -> Result<Value, RpcError> {
        Ok(d.call(name, Some(&arguments))?["structuredContent"].take())
    }

    fn lookup(d: &Discovery) -> Result<Value, RpcError> {
        call(
            d,
            "get_guide_section",
            json!({"doc":"docs/zinc.md","anchor":"phrase"}),
        )
    }

    fn keys(value: &Value) -> TestResult<Vec<&str>> {
        let map = value.as_object().ok_or("expected an object")?;
        Ok(map.keys().map(String::as_str).collect())
    }

    #[test]
    fn guide_document_refusals_follow_python_validation_order() -> TestResult {
        type Case = (fn(&mut Value), &'static str);
        let valid = sco_pyjson::loads(FIXTURE)?;
        let cases: &[Case] = &[
            (|d| *d = Value::Null, "unexpected top-level keys"),
            (
                |d| {
                    d["schema_version"] = true.into();
                    d["source_sha"] = false.into();
                },
                "unsupported schema_version; expected 1",
            ),
            (
                |d| d["source_sha"] = "A".repeat(40).into(),
                "invalid source_sha",
            ),
            (
                |d| d["sdk_version"] = "\x1c".into(),
                "invalid sdk_version or source",
            ),
            (
                |d| d["source"] = "elsewhere".into(),
                "invalid sdk_version or source",
            ),
            (|d| d["text_limit"] = 65537.into(), "invalid text_limit"),
            (|d| d["docs"] = false.into(), "invalid docs or sections"),
            (|d| d["sections"] = json!({}), "invalid docs or sections"),
            (
                |d| d["docs"][0]["sections"] = 4.0.into(),
                "invalid docs entry",
            ),
            (|d| d["docs"][0] = json!({}), "invalid docs entry"),
            (
                |d| d["docs"][1]["doc"] = "docs/zinc.md".into(),
                "invalid docs entry",
            ),
            (|d| d["sections"][0] = json!({}), "section has unknown keys"),
            (
                |d| d["sections"][0]["text"] = Value::Null,
                "invalid section text",
            ),
            (
                |d| {
                    d["sections"][0]["heading"] = "ø".repeat(513).into();
                    d["sections"][0]["level"] = true.into();
                },
                "invalid section text",
            ),
            (
                |d| d["sections"][0]["level"] = true.into(),
                "invalid section level or truncated flag",
            ),
            (
                |d| d["sections"][0]["truncated"] = 0.into(),
                "invalid section level or truncated flag",
            ),
            (
                |d| d["sections"][0]["doc"] = "unlisted".into(),
                "duplicate or undeclared section",
            ),
            (
                |d| d["sections"][4]["anchor"] = "z-first".into(),
                "duplicate or undeclared section",
            ),
            (
                |d| d["docs"][0]["sections"] = (-1).into(),
                "docs section counts disagree with sections",
            ),
        ];
        for &(change, error) in cases {
            let mut data = valid.clone();
            change(&mut data);
            assert_eq!(parse_guides(data).err(), Some(error));
        }
        Ok(())
    }

    #[test]
    fn guide_file_selection_and_first_use_cache() -> TestResult {
        let dir = tempfile::tempdir()?;
        let catalogue = dir.path().join("catalogue.json");
        fs::write(&catalogue, sco_pyjson::dumps(&testing::catalogue_fixture()))?;
        let sibling = dir.path().join("sdk-guides.json");
        let from_sibling = open(CatalogueSource::Path(catalogue.clone()), None, None)?;
        let empty_flag = open(
            CatalogueSource::Path(catalogue.clone()),
            Some(String::new()),
            None,
        )?;
        fs::write(&sibling, FIXTURE)?;
        let result = lookup(&from_sibling)?;
        assert_eq!(result["section"]["text"], "Grove ember glows. Ember.");
        assert_eq!(
            result["guides"],
            json!({
                "mode":"file","source":"sdk-guides.json beside the catalogue",
                "source_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","matches_catalogue_source_sha":true
            })
        );
        assert_eq!(
            keys(&result["guides"])?,
            [
                "mode",
                "source",
                "source_sha",
                "matches_catalogue_source_sha"
            ]
        );
        assert_eq!(lookup(&empty_flag)?["guides"]["source"], "--guides file");

        let selected = dir.path().join("selected.json");
        fs::write(&selected, b"[]")?;
        let refused = open(
            embedded(Cow::Borrowed(FIXTURE)),
            Some(
                selected
                    .to_str()
                    .ok_or("expected a Unicode path")?
                    .to_owned(),
            ),
            None,
        )?;
        assert_eq!(
            lookup(&refused)?["error"],
            "SDK guides unavailable: --guides file refused: unexpected top-level keys"
        );
        fs::write(selected, FIXTURE)?;
        assert_eq!(
            lookup(&refused)?["error"],
            "SDK guides unavailable: --guides file refused: unexpected top-level keys"
        );

        fs::remove_file(sibling)?;
        assert_eq!(lookup(&from_sibling)?, result);
        let missing = open(
            CatalogueSource::Path(catalogue),
            Some(String::new()),
            Some(Arc::new(MemoryRoot::new(&[]))),
        )?;
        assert_eq!(
            lookup(&missing)?["error"],
            "SDK guides unavailable: --guides file unreadable: FileNotFoundError"
        );
        Ok(())
    }

    #[test]
    fn guide_file_read_and_parse_failures() -> TestResult {
        let cases: &[(&[u8], &str)] = &[
            (
                b"\xff",
                "'utf-8' codec can't decode byte 0xff in position 0: invalid start byte",
            ),
            (br#"{"a":1,"a":2}"#, "Duplicate JSON object key"),
            (b"NaN", "Non-finite JSON number"),
            (
                b"{",
                "Expecting property name enclosed in double quotes: line 1 column 2 (char 1)",
            ),
        ];
        for &(raw, error) in cases {
            let d = open(embedded(Cow::Borrowed(raw)), None, None)?;
            assert_eq!(
                lookup(&d)?["error"],
                Value::from(format!(
                    "SDK guides unavailable: sdk-guides.json beside the catalogue refused: {error}"
                ))
            );
        }
        let oversized = embedded(Cow::Owned(vec![b' '; MAX_GUIDES + 1]));
        let d = open(oversized, None, None)?;
        assert_eq!(
            lookup(&d)?["error"],
            "SDK guides unavailable: sdk-guides.json beside the catalogue exceeds 16 MiB"
        );

        let dir = tempfile::tempdir()?;
        let path = dir.path().to_str().ok_or("expected a Unicode path")?;
        let d = open(
            embedded(Cow::Borrowed(FIXTURE)),
            Some(path.to_owned()),
            None,
        )?;
        let directory_class = if cfg!(windows) {
            "PermissionError"
        } else {
            "IsADirectoryError"
        };
        assert_eq!(
            lookup(&d)?["error"],
            Value::from(format!(
                "SDK guides unavailable: --guides file unreadable: {directory_class}"
            ))
        );
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn guide_file_refuses_a_device_before_reading() -> TestResult {
        let d = open(embedded(Cow::Borrowed(FIXTURE)), Some("NUL".into()), None)?;
        assert_eq!(
            lookup(&d)?["error"],
            "SDK guides unavailable: --guides file is not a regular file"
        );
        Ok(())
    }

    fn ranking(value: &Value) -> TestResult<Value> {
        let sections = value["sections"]
            .as_array()
            .ok_or("expected ranked sections")?;
        Ok(Value::Array(
            sections
                .iter()
                .map(|item| json!([item["anchor"], item["score"], item["matched_terms"]]))
                .collect(),
        ))
    }

    #[test]
    fn guide_search_weights_phrases_ties_and_paging() -> TestResult {
        let d = open(embedded(Cow::Borrowed(FIXTURE)), None, None)?;
        let query = "How do grove ember GROVE?";
        let first = call(&d, "search_guides", json!({"query":query}))?;
        assert_eq!(first["query_terms"], json!(["grove", "ember"]));
        assert_eq!(
            ranking(&first)?,
            json!([
                ["phrase", 23.638, 2],
                ["prefix", 16.634, 2],
                ["z-first", 1.751, 2],
                ["a-second", 1.751, 2],
                ["single", 1.751, 1]
            ])
        );
        assert_eq!(first["sections"][0]["snippet"], "Grove ember glows. Ember.");
        assert_eq!(
            keys(&first)?,
            [
                "query_terms",
                "sections",
                "total_matches",
                "limit",
                "cursor",
                "next_cursor",
                "guides",
                "conclusions",
                "provenance"
            ]
        );
        assert_eq!(
            keys(&first["sections"][0])?,
            [
                "doc",
                "title",
                "heading",
                "anchor",
                "level",
                "url",
                "matched_terms",
                "score",
                "truncated",
                "snippet"
            ]
        );
        assert_eq!(first["total_matches"], 6);
        assert_eq!(first["cursor"], "0");
        assert_eq!(first["next_cursor"], "5");
        let second = call(
            &d,
            "search_guides",
            json!({"query":query,"cursor":"2","limit":2}),
        )?;
        assert_eq!(
            ranking(&second)?,
            json!([["z-first", 1.751, 2], ["a-second", 1.751, 2]])
        );
        assert_eq!(second["cursor"], "2");
        assert_eq!(second["limit"], 2);
        assert_eq!(second["next_cursor"], "4");
        let last = call(
            &d,
            "search_guides",
            json!({"query":query,"cursor":"4","limit":2}),
        )?;
        assert_eq!(
            ranking(&last)?,
            json!([["single", 1.751, 1], ["only-ember", 0.875, 1]])
        );
        assert_eq!(last["next_cursor"], Value::Null);
        for cursor in ["6", "999999"] {
            let empty = call(&d, "search_guides", json!({"query":query,"cursor":cursor}))?;
            assert_eq!(empty["sections"], json!([]));
            assert_eq!(empty["cursor"], cursor);
            assert_eq!(empty["next_cursor"], Value::Null);
        }

        let filtered = call(
            &d,
            "search_guides",
            json!({"query":query,"doc":"docs/zinc.md"}),
        )?;
        assert_eq!(
            ranking(&filtered)?,
            json!([
                ["phrase", 23.638, 2],
                ["z-first", 1.751, 2],
                ["a-second", 1.751, 2]
            ])
        );
        let rare = call(&d, "search_guides", json!({"query":"grove zinger"}))?;
        assert_eq!(
            ranking(&rare)?,
            json!([
                ["prefix", 12.257, 1],
                ["phrase", 6.128, 1],
                ["spare", 2.079, 1],
                ["single", 1.751, 1],
                ["z-first", 0.875, 1]
            ])
        );
        let path_hits = call(&d, "search_guides", json!({"query":"amber"}))?;
        assert_eq!(
            ranking(&path_hits)?,
            json!([
                ["prefix", 3.612, 1],
                ["single", 3.612, 1],
                ["only-ember", 3.612, 1]
            ])
        );
        let no_hits = call(&d, "search_guides", json!({"query":"void"}))?;
        assert_eq!(no_hits["total_matches"], 0);
        assert_eq!(no_hits["sections"], json!([]));
        Ok(())
    }

    #[test]
    fn scores_tie_after_rounding_and_unknown_docs_use_python_unicode_order() -> TestResult {
        let docs = sco_pyjson::loads(
            br#"[
            {"doc":"focus","title":"Notes","url":"notes","sections":2},
            {"doc":"filler","title":"Notes","url":"notes","sections":13},
            {"doc":"\ue000","title":"Notes","url":"notes","sections":0},
            {"doc":"\ud800","title":"Notes","url":"notes","sections":0}
        ]"#,
        )?;
        let sections: Vec<_> = [
            ("cloud cloud cloud cloud", 1),
            ("vapor vapor vapor vapor vapor", 1),
            ("cloud and vapor", 2),
            ("cloud", 4),
            ("vapor", 7),
        ]
        .into_iter()
        .flat_map(|(body, n)| std::iter::repeat_n(body, n))
        .enumerate()
        .map(|(order, text)| {
            json!({
                "doc": if order < 2 { "focus" } else { "filler" },
                "title":"Notes","heading":"Notes","anchor":order.to_string(),
                "level":1,"text":text,"truncated":false,"url":"notes"
            })
        })
        .collect();
        let data = json!({
            "schema_version":1,"sdk_version":"1.0.0","source_sha":null,"source":"site/public-inputs.json",
            "text_limit":512,"docs":docs,"sections":sections
        });
        let d = open(
            embedded(Cow::Owned(sco_pyjson::dumps(&data).into_bytes())),
            None,
            None,
        )?;
        let sorted = call(
            &d,
            "search_guides",
            json!({"query":"cloud vapor","doc":"focus"}),
        )?;
        assert_eq!(ranking(&sorted)?, json!([["0", 4.581, 1], ["1", 4.581, 1]]));
        assert_eq!(sorted["guides"]["matches_catalogue_source_sha"], false);
        let unknown = call(&d, "search_guides", json!({"query":".--","doc":"no-doc"}))?;
        assert_eq!(
            sco_pyjson::dumps(&unknown["error"]),
            r#""Unknown doc; known docs: filler, focus, \ud800, \ue000""#
        );
        Ok(())
    }

    #[test]
    fn guide_tokenization_and_snippet_boundaries() {
        for (query, expected) in [
            ("--- ...", &[][..]),
            ("A a I me", &["me"][..]),
            ("ß ＋ ..Grove--- -ember..", &["ss", "grove", "ember"][..]),
            ("An X grove .z.", &["grove"][..]),
        ] {
            let folded = casefold(query);
            let terms: Vec<_> = guide_terms(&folded)
                .into_iter()
                .map(|term| term.word)
                .collect();
            assert_eq!(terms, expected);
        }
        let snippets = [
            (
                format!(
                    "{}  \tcatapult  {} cat  \n{}",
                    "a".repeat(100),
                    "b".repeat(20),
                    "c".repeat(400)
                ),
                "cat",
                format!(
                    "...{} catapult {} cat {}...",
                    "a".repeat(46),
                    "b".repeat(20),
                    "c".repeat(234)
                ),
            ),
            (
                format!("{} x+++ {}", "ß".repeat(50), "m".repeat(350)),
                "++",
                format!("...{} x+++ {}...", "ß".repeat(27), "m".repeat(287)),
            ),
            ("z".repeat(321), "cat", format!("{}...", "z".repeat(320))),
            (
                format!("{} cat", "d".repeat(100)),
                "cat",
                format!("...{} cat", "d".repeat(79)),
            ),
            (
                "lead\x1cwords  cATapult then\tCAt.".into(),
                "cat",
                "lead words cATapult then CAt.".into(),
            ),
        ];
        for (text, query, expected) in snippets {
            assert_eq!(guide_snippet(&text, &guide_terms(query)), expected);
        }
    }

    #[test]
    fn guide_section_lookup_and_argument_refusals() -> TestResult {
        let d = open(embedded(Cow::Borrowed(FIXTURE)), None, None)?;
        let result = lookup(&d)?;
        let original = sco_pyjson::loads(FIXTURE)?;
        assert_eq!(
            sco_pyjson::dumps(&result["section"]),
            sco_pyjson::dumps(&original["sections"][0])
        );
        assert_eq!(
            keys(&result)?,
            ["section", "guides", "conclusions", "provenance"]
        );
        for (doc, anchor) in [
            ("docs/zinc.md", "Phrase"),
            ("docs/amber.md", "phrase"),
            ("docs/empty.md", "phrase"),
            ("docs/unknown.md", "phrase"),
        ] {
            let result = call(&d, "get_guide_section", json!({"doc":doc,"anchor":anchor}))?;
            assert_eq!(
                result["error"],
                "Unknown guide section; pass a doc and anchor that search_guides returned"
            );
        }
        for (name, args, error) in [
            (
                "get_guide_section",
                json!({"doc":"docs/zinc.md"}),
                "Unknown or missing argument; consult tools/list inputSchema",
            ),
            (
                "get_guide_section",
                json!({"anchor":"phrase"}),
                "Unknown or missing argument; consult tools/list inputSchema",
            ),
            (
                "get_guide_section",
                json!({"doc":"docs/zinc.md","anchor":0}),
                "anchor must be a nonempty bounded string",
            ),
            (
                "search_guides",
                json!({"query":"grove","cursor":"01"}),
                "cursor does not match the advertised pattern",
            ),
            (
                "search_guides",
                json!({"query":".--"}),
                "query has no searchable words",
            ),
        ] {
            assert_eq!(call(&d, name, args)?["error"], error);
        }
        Ok(())
    }

    #[test]
    fn guide_unavailable_without_file_or_supported_builder() -> TestResult {
        static WRONG_REVISION: &[(&str, &[u8])] =
            &[("tools/sdk_guides.py", b"# A different build revision.\r\n")];
        let cases: [(Option<Arc<dyn RootFs>>, &str); 3] = [
            (
                None,
                "SDK guides unavailable: no sdk-guides.json beside the catalogue and no --repo-root; \
                 build it with tools/sdk_guides.py build, or use an SDK kit that ships it",
            ),
            (
                Some(Arc::new(MemoryRoot::new(&[]))),
                "SDK guides unavailable: tools/sdk_guides.py unavailable beneath --repo-root (missing, \
                 symlink, not a regular file or over 256 KiB), and no sdk-guides.json beside the catalogue",
            ),
            (
                Some(Arc::new(MemoryRoot::new(WRONG_REVISION))),
                "SDK guides unavailable: tools/sdk_guides.py beneath --repo-root is not the revision sco \
                 reproduces (sco does not execute Python; use tools/sco-core-mcp/server.py with this checkout), \
                 and no sdk-guides.json beside the catalogue",
            ),
        ];
        let catalogue = testing::catalogue_fixture();
        for (root, error) in cases {
            let d = testing::discovery(&catalogue, root);
            assert_eq!(lookup(&d)?["error"], error);
            let search = call(&d, "search_guides", json!({"query":"grove"}))?;
            assert_eq!(search["error"], error);
        }
        Ok(())
    }

    #[test]
    fn source_build_reports_context_and_preserves_exception_classes() -> TestResult {
        let dir = tempfile::tempdir()?;
        let path = dir.path();
        for name in ["tools", "site", "sdk", "docs"] {
            fs::create_dir(path.join(name))?;
        }
        fs::write(
            path.join(BUILDER),
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../../../tools/sdk_guides.py"
            )),
        )?;
        let root: Arc<dyn RootFs> = Arc::new(DiskRoot::new(path)?);
        let catalogue = testing::catalogue_fixture();
        let section = || {
            let d = testing::discovery(&catalogue, Some(Arc::clone(&root)));
            call(
                &d,
                "get_guide_section",
                json!({"doc":"docs/bloom.md","anchor":"bloom"}),
            )
        };
        let allowlist = path.join("site/public-inputs.json");
        let invalid_name = format!("docs/{}.txt", "ø".repeat(320));
        let invalid = json!({"schema_version":1,"docs":[invalid_name]});
        fs::write(&allowlist, sco_pyjson::dumps(&invalid))?;
        assert_eq!(
            section()?["error"],
            Value::from(format!(
                "SDK guides unavailable: tools/sdk_guides.py failed: GuidesError: not a public guide input: docs/{}",
                "ø".repeat(269)
            ))
        );
        fs::write(
            allowlist,
            br#"{"schema_version":1,"docs":["docs/bloom.md"]}"#,
        )?;
        fs::write(path.join("sdk/components.json"), br#"{"components":[]}"#)?;
        fs::write(
            path.join("docs/bloom.md"),
            b"# Bloom\r\n\r\nA plain bloom.\r\n",
        )?;
        let version = path.join("sdk/VERSION");
        assert_eq!(
            section()?["error"],
            "SDK guides unavailable: tools/sdk_guides.py could not read its inputs: FileNotFoundError"
        );
        fs::write(&version, b"\xff")?;
        assert_eq!(
            section()?["error"],
            "SDK guides unavailable: tools/sdk_guides.py failed: UnicodeDecodeError: \
             'utf-8' codec can't decode byte 0xff in position 0: invalid start byte"
        );
        fs::write(&version, b"\r\n")?;
        assert_eq!(
            section()?["error"],
            "SDK guides unavailable: tools/sdk_guides.py failed: ValueError: invalid sdk_version or source"
        );
        fs::write(version, b"\x1c1.0.0\r\n")?;
        let result = section()?;
        assert_eq!(result["section"]["text"], "A plain bloom.");
        assert_eq!(
            result["guides"],
            json!({
                "mode":"source",
                "source":"tools/sdk_guides.py beneath --repo-root, built in memory on first use",
                "source_sha":null,"matches_catalogue_source_sha":null
            })
        );

        let refused_file = open(embedded(Cow::Borrowed(b"[]")), None, Some(root))?;
        assert_eq!(
            lookup(&refused_file)?["error"],
            "SDK guides unavailable: sdk-guides.json beside the catalogue refused: unexpected top-level keys"
        );
        Ok(())
    }

    #[test]
    fn guide_builder_revision_matches_normalized_repository_source() -> TestResult {
        let root = DiskRoot::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../.."))?;
        let source = read_example(&root, BUILDER_PARTS, MAX_EXAMPLE)?;
        assert_eq!(sha256_hex(source.as_bytes()), guides_build::SOURCE_SHA256);
        Ok(())
    }
}
