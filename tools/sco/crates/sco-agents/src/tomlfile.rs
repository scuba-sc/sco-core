// SPDX-License-Identifier: GPL-3.0-only

use std::ops::Range;
use toml_edit::{Document, InlineTable, Item, Table, Value};

use crate::{line_end, Result, NAME};

const PARENT: &str = "mcp_servers";
const HEADER: &str = "[mcp_servers.sco-core]";
const POSITION: &str = "cannot locate registration in TOML source";

pub(super) struct Entry<'a> {
    text: &'a str,
    doc: Document<&'a str>,
}

impl<'a> Entry<'a> {
    pub(super) fn parse(text: &'a str) -> Result<Self> {
        // DocumentMut's writer reconstructs line endings, including the last one.
        // Keep Document's source spans instead and render only our own values.
        let doc = Document::parse(text).map_err(|_| "invalid TOML configuration")?;
        if doc.get(PARENT).is_some_and(|item| !item.is_table_like()) {
            return Err("registration container is not a table");
        }
        Ok(Self { text, doc })
    }

    fn item(&self) -> Option<&Item> {
        self.doc.get(PARENT)?.as_table_like()?.get(NAME)
    }

    pub(super) fn current(&self, binary: &str) -> bool {
        let Some(table) = self.item().and_then(Item::as_table_like) else {
            return false;
        };
        table.len() == 2
            && table.get("command").and_then(Item::as_str) == Some(binary)
            && table
                .get("args")
                .and_then(Item::as_array)
                .is_some_and(|args| {
                    args.len() == 1 && args.get(0).and_then(Value::as_str) == Some("mcp")
                })
    }

    pub(super) fn rewrite(&self, binary: &str) -> Result<String> {
        // Let toml_edit choose/escape a TOML string, especially for Windows paths.
        let command = Value::from(binary).to_string();
        let inline = || format!("{{ command = {command}, args = [\"mcp\"] }}");
        let item = self.item();
        if let Some(value) = item.and_then(Item::as_value) {
            if !value.as_inline_table().is_some_and(InlineTable::is_dotted) {
                return patches(self.text, vec![(value.span().ok_or(POSITION)?, inline())]);
            }
        }
        if let Some(parent) = self.doc.get(PARENT).and_then(Item::as_inline_table) {
            // Inline tables are closed to later [headers]. Insert into the same
            // braces, including when dotted keys describe the old registration.
            return inline_edit(self.text, parent, inline());
        }

        let text = self.text;
        let eol = line_end(text);
        let mut owned = Vec::new();
        if let Some(item) = item {
            collect_lines(text, item, &mut owned)?;
        }
        owned.sort_unstable_by_key(|s| s.full.start);
        let header = item
            .and_then(Item::as_table)
            .filter(|t| !t.is_implicit())
            .map(|t| table_header(text, t).map(|s| s.full))
            .transpose()?;
        let header_text = match &header {
            Some(range) => text
                .get(range.clone())
                .ok_or(POSITION)?
                .trim_end_matches(['\r', '\n']),
            None => HEADER,
        };
        let body = format!("{header_text}{eol}command = {command}{eol}args = [\"mcp\"]");
        // A dotted assignment can be interleaved with unrelated top-level keys.
        // Never introduce a table header before such keys: it would reparent them.
        let replaced_eof =
            !text.ends_with('\n') && owned.last().is_some_and(|s| s.full.end == text.len());
        let header_start = header.as_ref().map(|r| r.start);
        let at = if replaced_eof { None } else { header_start };
        let mut edits = Vec::with_capacity(owned.len());
        for statement in owned {
            // The main header retains its original comment in `body`. Every
            // other removed statement leaves its trailing comment on its own line.
            if Some(statement.full.start) == header_start {
                let insert = if at.is_some() {
                    format!("{body}{eol}")
                } else {
                    String::new()
                };
                edits.push((statement.full, insert));
            } else {
                edits.push((statement.cut, String::new()));
            }
        }
        let mut after = patches(text, edits)?;
        if at.is_none() {
            if let Some(last) = after
                .strip_prefix('\u{feff}')
                .unwrap_or(&after)
                .lines()
                .next_back()
            {
                let needs_blank = !last.trim_matches([' ', '\t']).is_empty();
                if !after.ends_with('\n') {
                    after.push_str(eol);
                }
                if needs_blank {
                    after.push_str(eol);
                }
            }
            after.push_str(&body);
            if text.ends_with('\n') {
                after.push_str(eol);
            }
        }
        Ok(after)
    }
}

struct Statement {
    full: Range<usize>,
    cut: Range<usize>,
}

// A TOML statement may contain a multiline string, inline table, or array. Start
// from the parser's token range, not lines that merely look like [table headers].
fn statement(text: &str, token: Range<usize>) -> Result<Statement> {
    let prefix = text.get(..token.start).ok_or(POSITION)?;
    let suffix = text.get(token.end..).ok_or(POSITION)?;
    let start = prefix.rfind('\n').map_or_else(
        || if prefix.starts_with('\u{feff}') { 3 } else { 0 },
        |i| i + 1,
    );
    let end = suffix.find('\n').map_or(text.len(), |i| token.end + i + 1);
    let full = start..end;
    let cut = if let Some(hash) = suffix[..end - token.end].find('#') {
        // Look only after the parsed token: a '#' inside a string is not a comment.
        // Keep the original indentation and the comment's exact line ending.
        let before = &prefix[start..];
        let indent = before.len() - before.trim_start_matches([' ', '\t']).len();
        start + indent..token.end + hash
    } else {
        full.clone()
    };
    Ok(Statement { full, cut })
}

fn table_header(text: &str, table: &Table) -> Result<Statement> {
    statement(text, table.span().ok_or(POSITION)?)
}

fn collect_table(text: &str, table: &Table, out: &mut Vec<Statement>) -> Result<()> {
    if !table.is_implicit() {
        out.push(table_header(text, table)?);
    }
    for (_, item) in table.iter() {
        collect_lines(text, item, out)?;
    }
    Ok(())
}

fn collect_lines(text: &str, item: &Item, out: &mut Vec<Statement>) -> Result<()> {
    match item {
        Item::Value(v) => out.push(statement(text, v.span().ok_or(POSITION)?)?),
        Item::Table(t) => collect_table(text, t, out)?,
        Item::ArrayOfTables(a) => {
            for t in a.iter() {
                collect_table(text, t, out)?;
            }
        }
        Item::None => return Err(POSITION),
    }
    Ok(())
}

fn skip_inline_trivia(text: &str, mut pos: usize) -> usize {
    loop {
        match text.as_bytes().get(pos) {
            Some(b' ' | b'\t' | b'\r' | b'\n') => pos += 1,
            Some(b'#') => pos += text[pos..].find('\n').unwrap_or(text.len() - pos),
            _ => return pos,
        }
    }
}

fn inline_edit(text: &str, parent: &InlineTable, value: String) -> Result<String> {
    let span = parent.span().ok_or(POSITION)?;
    let mut fields = Vec::new();
    for (path, v) in parent.get_values() {
        let target = path.first().ok_or(POSITION)?.get() == NAME;
        fields.push((v.span().ok_or(POSITION)?, target));
    }
    fields.sort_unstable_by_key(|(span, _)| span.start);
    let mut replacement = Some(format!("{NAME} = {value}"));
    let mut prev_comma = None;
    let mut last_value_end = span.start + 1;
    let mut edits = Vec::new();
    for (v, target) in fields {
        let key = skip_inline_trivia(text, prev_comma.map_or(span.start + 1, |i| i + 1));
        if target {
            if let Some(first) = replacement.take() {
                edits.push((key..v.end, first));
            } else {
                let comma = prev_comma.ok_or(POSITION)?;
                edits.push((comma..comma + 1, String::new()));
                edits.push((key..v.end, String::new()));
            }
        }
        last_value_end = v.end;
        let sep = skip_inline_trivia(text, v.end);
        prev_comma = (text.as_bytes().get(sep) == Some(&b',')).then_some(sep);
    }
    if let Some(new_pair) = replacement {
        let close = span.end.checked_sub(1).ok_or(POSITION)?;
        let at = text
            .get(..close)
            .ok_or(POSITION)?
            .trim_end_matches([' ', '\t'])
            .len();
        if !parent.is_empty() && prev_comma.is_none() {
            edits.push((last_value_end..last_value_end, ",".to_owned()));
        }
        let mut insert = String::new();
        if !parent.is_empty() {
            insert.push(' ');
        }
        insert.push_str(&new_pair);
        if parent.trailing_comma() {
            insert.push(',');
        }
        edits.push((at..at, insert));
    }
    patches(text, edits)
}

fn patches(text: &str, mut edits: Vec<(Range<usize>, String)>) -> Result<String> {
    // Stable sort also preserves insertion order for a comma and a new field at
    // the same point. Source slices, not a reserialized document, fill every gap.
    edits.sort_by_key(|(span, _)| span.start);
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    for (span, replacement) in edits {
        out.push_str(text.get(pos..span.start).ok_or(POSITION)?);
        out.push_str(&replacement);
        pos = span.end;
    }
    out.push_str(text.get(pos..).ok_or(POSITION)?);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewrite(text: &str, command: &str) -> Result<String> {
        let entry = Entry::parse(text)?;
        assert!(!entry.current(command));
        let after = entry.rewrite(command)?;
        assert!(Entry::parse(&after)?.current(command));
        Ok(after)
    }

    #[test]
    fn replacement_preserves_interleaved_tables_crlf_and_missing_newline() -> Result<()> {
        let before = "# account@example.com\r\n[mcp_servers.'sco-core']  # header\r\nextra = '''line one\r\n[not.a.header]\r\nline three'''\r\n[mcp_servers.other]  # keep\r\n x  = [  1,  ]\r\n[mcp_servers.sco-core.env]\r\nkey = 'discard'\r\n# keep this comment\r\n[tail]\r\nq = 3";
        let expected = "# account@example.com\r\n[mcp_servers.'sco-core']  # header\r\ncommand = \"sco\"\r\nargs = [\"mcp\"]\r\n[mcp_servers.other]  # keep\r\n x  = [  1,  ]\r\n# keep this comment\r\n[tail]\r\nq = 3";
        assert_eq!(rewrite(before, "sco")?, expected);
        Ok(())
    }

    #[test]
    fn appends_without_changing_any_existing_bytes() -> Result<()> {
        for (before, after) in [
            ("", "[mcp_servers.sco-core]\ncommand = \"sco\"\nargs = [\"mcp\"]"),
            ("# preface", "# preface\n\n[mcp_servers.sco-core]\ncommand = \"sco\"\nargs = [\"mcp\"]"),
            ("[other]\r\nk=1\r\n", "[other]\r\nk=1\r\n\r\n[mcp_servers.sco-core]\r\ncommand = \"sco\"\r\nargs = [\"mcp\"]\r\n"),
            ("[other]\nk=1\n \t\n", "[other]\nk=1\n \t\n[mcp_servers.sco-core]\ncommand = \"sco\"\nargs = [\"mcp\"]\n"),
        ] {
            assert_eq!(rewrite(before, "sco")?, after);
        }
        Ok(())
    }

    #[test]
    fn windows_path_round_trips_and_dotted_keys_do_not_reparent_neighbors() -> Result<()> {
        let before = "mcp_servers.sco-core.args = []\nuntouched   = 2 # comment\nmcp_servers.sco-core.env.key = 'old'\n[mcp_servers.other]\nkeep = true";
        let command = r#"example\tools with spaces\sco.exe"#;
        let after = rewrite(before, command)?;
        assert!(after.starts_with("untouched   = 2 # comment\n[mcp_servers.other]\nkeep = true\n"));
        assert!(!after.ends_with('\n'));
        assert!(Entry::parse("[mcp_servers.sco-core]\nargs=['mcp',] # x\ncommand='example\\tools with spaces\\sco.exe'")?.current(command));
        Ok(())
    }

    #[test]
    fn removed_dotted_assignments_leave_their_trailing_comments() -> Result<()> {
        let before = concat!(
            "  mcp_servers.sco-core.args = ['# inside a value']  # keep this note\r\n",
            "unrelated = 1\r\n",
            "mcp_servers.sco-core.extra = '''multi\r\nline # not a comment''' # last note"
        );
        let expected = concat!(
            "  # keep this note\r\nunrelated = 1\r\n# last note\r\n\r\n",
            "[mcp_servers.sco-core]\r\ncommand = \"sco\"\r\nargs = [\"mcp\"]"
        );
        assert_eq!(rewrite(before, "sco")?, expected);
        Ok(())
    }

    #[test]
    fn inline_parent_preserves_sibling_members_and_trailing_comment() -> Result<()> {
        let before = "mcp_servers = { other= { z=1 } }  # untouched";
        assert_eq!(rewrite(before, "sco")?, "mcp_servers = { other= { z=1 }, sco-core = { command = \"sco\", args = [\"mcp\"] } }  # untouched");
        let before = "[mcp_servers]\nsco-core   = {env={}} # inline\nother = {}";
        assert_eq!(rewrite(before, "sco")?, "[mcp_servers]\nsco-core   = { command = \"sco\", args = [\"mcp\"] } # inline\nother = {}");
        let before = "mcp_servers={sco-core.args=[], other=3, sco-core.env.x=1}";
        let after = rewrite(before, "sco")?;
        assert!(after.contains(", other=3"));
        Ok(())
    }

    #[test]
    fn refuses_duplicates_and_wrong_container() {
        for bad in [
            "mcp_servers = 1",
            "mcp_servers = []",
            "[mcp_servers.sco-core]\ncommand=1\ncommand=2",
            "[mcp_servers.sco-core]\n[mcp_servers.sco-core]",
            "not valid",
        ] {
            assert!(Entry::parse(bad).is_err());
        }
    }
}
