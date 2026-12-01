// SPDX-License-Identifier: GPL-3.0-only

use sco_pyjson::{Map, Value};
use std::borrow::Cow;
use std::ops::Range;

use crate::Result;

const INVALID: &str = "invalid JSON configuration";

struct Scanner<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Scanner<'a> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn require(&mut self, byte: u8) -> Result<()> {
        if self.eat(byte) {
            Ok(())
        } else {
            Err(INVALID)
        }
    }

    fn trivia(&mut self) -> Result<()> {
        loop {
            while matches!(self.peek(), Some(b' ' | b'\r' | b'\n' | b'\t')) {
                self.pos += 1;
            }
            let rest = &self.text[self.pos..];
            if rest.starts_with("//") {
                self.pos += rest.find(['\r', '\n']).unwrap_or(rest.len());
            } else if let Some(body) = rest.strip_prefix("/*") {
                self.pos += 2 + body.find("*/").ok_or(INVALID)? + 2;
            } else {
                return Ok(());
            }
        }
    }

    // Return a source span; unrelated credentials never need to be deserialized.
    fn string(&mut self) -> Result<&'a str> {
        let start = self.pos;
        self.require(b'"')?;
        loop {
            let b = self.peek().ok_or(INVALID)?;
            self.pos += 1;
            match b {
                b'"' => return Ok(&self.text[start..self.pos]),
                0..=31 => return Err(INVALID),
                b'\\' => {
                    let escape = self.peek().ok_or(INVALID)?;
                    self.pos += 1;
                    match escape {
                        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                        b'u' => {
                            for _ in 0..4 {
                                if !self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                                    return Err(INVALID);
                                }
                                self.pos += 1;
                            }
                        }
                        _ => return Err(INVALID),
                    }
                }
                _ => {}
            }
        }
    }

    fn key(&mut self) -> Result<&'a str> {
        let key = self.string()?;
        self.trivia()?;
        self.require(b':')?;
        self.trivia()?;
        Ok(key)
    }

    fn digits(&mut self) -> Result<()> {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.pos == start {
            Err(INVALID)
        } else {
            Ok(())
        }
    }

    fn number(&mut self) -> Result<()> {
        self.eat(b'-');
        if !self.eat(b'0') {
            self.digits()?;
        }
        if self.eat(b'.') {
            self.digits()?;
        }
        if self.eat(b'e') || self.eat(b'E') {
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            self.digits()?;
        }
        Ok(())
    }

    fn literal(&mut self, word: &str) -> Result<()> {
        if !self.text[self.pos..].starts_with(word) {
            return Err(INVALID);
        }
        self.pos += word.len();
        Ok(())
    }

    // Validate one complete value. Keep only the closing delimiters on the stack;
    // an unrelated deep object or very large JSON number is not a reason to refuse.
    fn value(&mut self) -> Result<()> {
        let mut stack = Vec::new();
        loop {
            match self.peek() {
                Some(open @ (b'{' | b'[')) => {
                    self.pos += 1;
                    self.trivia()?;
                    let close = if open == b'{' { b'}' } else { b']' };
                    if !self.eat(close) {
                        stack.push(close);
                        if open == b'{' {
                            self.key()?;
                        }
                        continue;
                    }
                }
                Some(b'"') => {
                    self.string()?;
                }
                Some(b'n') => self.literal("null")?,
                Some(b'f') => self.literal("false")?,
                Some(b't') => self.literal("true")?,
                Some(b'-' | b'0'..=b'9') => self.number()?,
                _ => return Err(INVALID),
            }
            loop {
                let Some(&close) = stack.last() else {
                    return Ok(());
                };
                self.trivia()?;
                if !self.eat(close) {
                    self.require(b',')?;
                    self.trivia()?;
                    if !self.eat(close) {
                        if close == b'}' {
                            self.key()?;
                        }
                        break;
                    }
                }
                stack.pop();
            }
        }
    }

    fn members(
        &mut self,
        mut visit: impl FnMut(&mut Self, usize, &'a str) -> Result<()>,
    ) -> Result<Object> {
        let open = self.pos;
        self.require(b'{')?;
        self.trivia()?;
        let mut last_end = None;
        let mut trailing_comma = false;
        while self.peek() != Some(b'}') {
            let key_at = self.pos;
            let key = self.key()?;
            visit(self, key_at, key)?;
            last_end = Some(self.pos);
            self.trivia()?;
            if !self.eat(b',') {
                break;
            }
            self.trivia()?;
            trailing_comma = self.peek() == Some(b'}');
        }
        let close = self.pos;
        self.require(b'}')?;
        Ok(Object {
            open,
            close,
            last_end,
            trailing_comma,
            found: None,
        })
    }

    // None is one arbitrary object key (a project path), not a recursive search.
    // A matching member counts even when its configuration value is malformed.
    fn contains_path(&mut self, path: &[Option<&str>]) -> Result<bool> {
        let Some((key, rest)) = path.split_first() else {
            self.value()?;
            return Ok(true);
        };
        if self.peek() != Some(b'{') {
            self.value()?;
            return Ok(false);
        }
        let mut found = false;
        self.members(|scan, _, raw| {
            if !found && key.is_none_or(|name| decoded(raw).as_deref() == Some(name)) {
                found = scan.contains_path(rest)?;
                Ok(())
            } else {
                scan.value()
            }
        })?;
        Ok(found)
    }

    fn locate(
        &mut self,
        name: &str,
        project_path: Option<&[Option<&str>]>,
    ) -> Result<(Object, bool)> {
        let mut found = None;
        let mut shadowed = false;
        let mut object = self.members(|scan, key_at, raw| {
            let key = decoded(raw);
            let start = scan.pos;
            if let Some(path) =
                project_path.filter(|_| !shadowed && key.as_deref() == Some("projects"))
            {
                shadowed = scan.contains_path(path)?;
            } else {
                scan.value()?;
            }
            if key.as_deref() == Some(name) {
                if found.is_some() {
                    return Err("duplicate registration key");
                }
                found = Some(Member {
                    key_at,
                    value: start..scan.pos,
                });
            }
            Ok(())
        })?;
        object.found = found;
        Ok((object, shadowed))
    }

    // Only follows the shape of the wanted entry. A mismatch may stop immediately:
    // the scanner above already validated the entire source document.
    fn matches(&mut self, wanted: &Value) -> Result<bool> {
        match wanted {
            Value::Object(map) if self.eat(b'{') => {
                self.trivia()?;
                let mut seen = vec![false; map.len()];
                while !self.eat(b'}') {
                    let Some(key) = decoded(self.key()?) else {
                        return Ok(false);
                    };
                    let Some((index, (_, value))) = map
                        .iter()
                        .enumerate()
                        .find(|(_, (k, _))| k.as_str() == key.as_ref())
                    else {
                        return Ok(false);
                    };
                    if seen[index] || !self.matches(value)? {
                        return Ok(false);
                    }
                    seen[index] = true;
                    self.trivia()?;
                    if self.eat(b',') {
                        self.trivia()?;
                    }
                }
                Ok(seen.into_iter().all(|s| s))
            }
            Value::Array(values) if self.eat(b'[') => {
                self.trivia()?;
                for value in values {
                    if !self.matches(value)? {
                        return Ok(false);
                    }
                    self.trivia()?;
                    if self.eat(b',') {
                        self.trivia()?;
                    }
                }
                Ok(self.eat(b']'))
            }
            Value::String(s) if self.peek() == Some(b'"') => {
                Ok(decoded(self.string()?).as_deref() == Some(s.as_str()))
            }
            Value::Bool(_) | Value::Number(_) | Value::Null
                if matches!(self.peek(), Some(b't' | b'f' | b'n' | b'-' | b'0'..=b'9')) =>
            {
                let start = self.pos;
                self.value()?;
                Ok(serde_json::from_str::<Value>(&self.text[start..self.pos])
                    .is_ok_and(|v| &v == wanted))
            }
            _ => Ok(false),
        }
    }
}

fn decoded(raw: &str) -> Option<Cow<'_, str>> {
    let inner = &raw[1..raw.len() - 1];
    if inner.contains('\\') {
        serde_json::from_str::<String>(raw).ok().map(Cow::Owned)
    } else {
        Some(Cow::Borrowed(inner))
    }
}

struct Member {
    key_at: usize,
    value: Range<usize>,
}

struct Object {
    open: usize,
    close: usize,
    last_end: Option<usize>,
    trailing_comma: bool,
    found: Option<Member>,
}

pub(super) struct Entry<'a> {
    text: &'a str,
    root: Object,
    container: Option<Object>,
    container_name: &'a str,
    name: &'a str,
    pub(super) project_shadow: bool,
}

impl<'a> Entry<'a> {
    pub(super) fn parse(
        text: &'a str,
        container_name: &'a str,
        name: &'a str,
        check_projects: bool,
    ) -> Result<Self> {
        let pos = if text.starts_with('\u{feff}') {
            '\u{feff}'.len_utf8()
        } else {
            0
        };
        let mut scan = Scanner { text, pos };
        scan.trivia()?;
        if scan.peek() != Some(b'{') {
            return Err("configuration root is not an object");
        }
        let project_path = [None, Some(container_name), Some(name)];
        let (root, project_shadow) = scan.locate(
            container_name,
            check_projects.then_some(project_path.as_slice()),
        )?;
        scan.trivia()?;
        if scan.pos != text.len() {
            return Err(INVALID);
        }
        let container = if let Some(member) = &root.found {
            scan.pos = member.value.start;
            if scan.peek() != Some(b'{') {
                return Err("registration container is not an object");
            }
            Some(scan.locate(name, None)?.0)
        } else {
            None
        };
        Ok(Self {
            text,
            root,
            container,
            container_name,
            name,
            project_shadow,
        })
    }

    fn member(&self) -> Option<&Member> {
        self.container.as_ref()?.found.as_ref()
    }

    pub(super) fn current(&self, wanted: &Value) -> Result<bool> {
        match self.member() {
            Some(member) => Scanner {
                text: self.text,
                pos: member.value.start,
            }
            .matches(wanted),
            None => Ok(false),
        }
    }

    pub(super) fn rewrite(&self, wanted: &Value) -> Result<String> {
        let text = self.text;
        let root_indent = indent_at(text, self.root.open);
        let unit = text[self.root.open..=self.root.close]
            .lines()
            .filter_map(|line| {
                let trimmed = line.trim_start_matches([' ', '\t']);
                let indent = line[..line.len() - trimmed.len()].strip_prefix(root_indent)?;
                (!trimmed.is_empty() && !indent.is_empty())
                    .then_some((!trimmed.starts_with('"'), indent))
            })
            .min_by_key(|(not_key, indent)| (*not_key, indent.len()))
            .map_or("  ", |(_, indent)| indent);
        let pretty = text[self.root.open..self.root.close].contains('\n');
        let eol = crate::line_end(text);
        let render = |value: &Value, indent: &str| -> Result<String> {
            if !pretty {
                return serde_json::to_string(value).map_err(|_| "cannot encode registration");
            }
            let formatted =
                serde_json::to_string_pretty(value).map_err(|_| "cannot encode registration")?;
            let mut out = String::with_capacity(formatted.len());
            for (index, line) in formatted.lines().enumerate() {
                if index != 0 {
                    out.push_str(eol);
                    out.push_str(indent);
                }
                let body = line.trim_start_matches(' ');
                for _ in 0..(line.len() - body.len()) / 2 {
                    out.push_str(unit);
                }
                out.push_str(body);
            }
            Ok(out)
        };
        if let Some(member) = self.member() {
            let replacement = render(wanted, indent_at(text, member.key_at))?;
            let mut out =
                String::with_capacity(text.len() - member.value.len() + replacement.len());
            out.push_str(&text[..member.value.start]);
            out.push_str(&replacement);
            out.push_str(&text[member.value.end..]);
            return Ok(out);
        }
        let wrapper;
        let (object, key, value) = match &self.container {
            Some(object) => (object, self.name, wanted),
            None => {
                let mut map = Map::new();
                map.insert(self.name.to_owned(), wanted.clone());
                wrapper = Value::Object(map);
                (&self.root, self.container_name, &wrapper)
            }
        };
        let parent_indent = indent_at(text, object.open);
        let indent = format!("{parent_indent}{unit}");
        let replacement = render(value, &indent)?;
        let end = object.last_end.unwrap_or(object.open + 1);
        // Insert the separator before any comment attached to the preceding value.
        // Insert the new member after that comment, before the closing indentation.
        let pos = text[..object.close].trim_end_matches([' ', '\t']).len();
        let own_line = pos > 0 && text.as_bytes()[pos - 1] == b'\n';
        let mut out = String::with_capacity(
            text.len() + replacement.len() + indent.len() * 2 + key.len() + 12,
        );
        out.push_str(&text[..end]);
        if object.last_end.is_some() && !object.trailing_comma {
            out.push(',');
        }
        out.push_str(&text[end..pos]);
        if pretty {
            if !own_line {
                out.push_str(eol);
            }
            out.push_str(&indent);
        }
        out.push_str(&serde_json::to_string(key).map_err(|_| "cannot encode registration key")?);
        out.push_str(if pretty { ": " } else { ":" });
        out.push_str(&replacement);
        if object.trailing_comma {
            out.push(',');
        }
        if pretty {
            out.push_str(eol);
            if !own_line {
                out.push_str(parent_indent);
            }
        }
        out.push_str(&text[pos..]);
        Ok(out)
    }
}

fn indent_at(text: &str, pos: usize) -> &str {
    let before = &text[..pos];
    let before = before.strip_prefix('\u{feff}').unwrap_or(before);
    let prefix = before.rsplit_once('\n').map_or(before, |(_, line)| line);
    &prefix[..prefix.len() - prefix.trim_start_matches([' ', '\t']).len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rewritten(text: &str, wanted: &Value) -> Result<String> {
        let entry = Entry::parse(text, "mcp", "sco-core", false)?;
        assert!(!entry.current(wanted)?);
        let after = entry.rewrite(wanted)?;
        assert!(Entry::parse(&after, "mcp", "sco-core", false)?.current(wanted)?);
        Ok(after)
    }

    #[test]
    fn keeps_one_leading_bom_without_counting_it_as_indentation() -> Result<()> {
        let before = "\u{feff}  {\r\n    \"other\": 1\r\n  }";
        let expected = "\u{feff}  {\r\n    \"other\": 1,\r\n    \"mcp\": {\r\n      \"sco-core\": {}\r\n    }\r\n  }";
        assert_eq!(rewritten(before, &json!({}))?, expected);
        assert!(Entry::parse("\u{feff}\u{feff}{}", "mcp", "sco-core", false).is_err());
        Ok(())
    }

    #[test]
    fn comment_only_object_supplies_its_own_indent() -> Result<()> {
        let before = "{\r\n\t// installed\r\n}";
        let expected = "{\r\n\t// installed\r\n\t\"mcp\": {\r\n\t\t\"sco-core\": {}\r\n\t}\r\n}";
        assert_eq!(rewritten(before, &json!({}))?, expected);
        Ok(())
    }

    #[test]
    fn replace_only_value_preserves_crlf_comments_and_final_newline_state() -> Result<()> {
        let before = "{\r\n\t\"mcp\": {\r\n\t\t\"sco-core\" /* key */ : /* left */ [false,] /* right */,\r\n\t\t\"other\": {\"account\":\"agent@example.com\"},\r\n\t},\r\n}";
        let expected = before.replace("[false,]", "{\r\n\t\t\t\"command\": \"sco\",\r\n\t\t\t\"args\": [\r\n\t\t\t\t\"mcp\"\r\n\t\t\t]\r\n\t\t}");
        assert_eq!(
            rewritten(before, &json!({"command":"sco", "args":["mcp"]}))?,
            expected
        );
        Ok(())
    }

    #[test]
    fn insert_last_member_leaves_prior_line_comment_and_spacing() -> Result<()> {
        let before = "{\n    \"mcp\": {\n        \"previous\" : [1,2] // separator precedes this\n    }\n}\n";
        let expected = "{\n    \"mcp\": {\n        \"previous\" : [1,2], // separator precedes this\n        \"sco-core\": {}\n    }\n}\n";
        assert_eq!(rewritten(before, &json!({}))?, expected);
        Ok(())
    }

    #[test]
    fn insert_container_preserves_trailing_comma_and_trailing_trivia() -> Result<()> {
        let before = "/*head*/ {\r\n  \"other\": \"x://y/*z*/\", // attached\r\n}\t/*tail*/";
        let expected = "/*head*/ {\r\n  \"other\": \"x://y/*z*/\", // attached\r\n  \"mcp\": {\r\n    \"sco-core\": {}\r\n  },\r\n}\t/*tail*/";
        assert_eq!(rewritten(before, &json!({}))?, expected);
        assert_eq!(rewritten("{}", &json!({}))?, r#"{"mcp":{"sco-core":{}}}"#);
        Ok(())
    }

    #[test]
    fn equality_ignores_order_escapes_and_comments_but_not_extra_members() -> Result<()> {
        let wanted = json!({"command":"sco", "args":["mcp"]});
        let input = r#"{"m\u0063p":{"sco-\u0063ore":{"args":["mcp",],/* x */"command":"s\u0063o",}},"n":1e9999}"#;
        assert!(Entry::parse(input, "mcp", "sco-core", false)?.current(&wanted)?);
        for stale in [
            r#"{"mcp":{"sco-core":{"args":["mcp"],"command":"sco","env":{}}}}"#,
            r#"{"mcp":{"sco-core":{"args":["mcp"],"command":"sco","command":"sco"}}}"#,
        ] {
            assert!(!Entry::parse(stale, "mcp", "sco-core", false)?.current(&wanted)?);
        }
        Ok(())
    }

    #[test]
    fn counts_only_the_designated_claude_project_container() -> Result<()> {
        let unrelated = r#"{"sco-core":0,"projects":{"sco-core":{"logs":{"mcpServers":{"sco-core":{}}},"mcpServers":{"other":{"sco-core":{}}}},"array":[{"mcpServers":{"sco-core":{}}}]},"elsewhere":{"projects":{"x":{"mcpServers":{"sco-core":{}}}}}}"#;
        assert!(!Entry::parse(unrelated, "mcpServers", "sco-core", true)?.project_shadow);
        let shadow =
            r#"{"pr\u006fjects":{"first":[],"next":{"mcpServers":{"sco-\u0063ore":null}}}}"#;
        assert!(Entry::parse(shadow, "mcpServers", "sco-core", true)?.project_shadow);
        assert!(!Entry::parse(shadow, "mcpServers", "sco-core", false)?.project_shadow);
        Ok(())
    }

    #[test]
    fn refuses_ambiguous_or_invalid_documents_including_unrelated_values() {
        for bad in [
            "[]",
            "{\"mcp\":null}",
            r#"{"mcp":{},"m\u0063p":{}}"#,
            r#"{"mcp":{"sco-core":{},"sco-\u0063ore":{}}}"#,
            r#"{"mcp":{},"tail":[1,,2]}"#,
            r#"{"x":{"y":1e+}}"#,
            r#"{"x":[01]}"#,
            r#"{"x":"\z"}"#,
            "{} /* unfinished",
            "{} followed",
        ] {
            assert!(Entry::parse(bad, "mcp", "sco-core", false).is_err());
        }
    }
}
