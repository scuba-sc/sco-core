// SPDX-License-Identifier: GPL-3.0-only
use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt::Display;

use sco_pyjson::has_surrogate_stand_in;

use crate::core::{codepoint_len, ToolError, Value};

const LABEL: u32 = 1;
const BUTTON: u32 = 2;
const TOGGLE: u32 = 3;
const SLIDER: u32 = 4;
const COMBO: u32 = 5;
const LIST: u32 = 6;
const TEXT_INPUT: u32 = 7;
const TABLE: u32 = 8;
const ROW: u32 = 9;
const COLUMN: u32 = 10;

const WIDGET_KINDS: [(&str, u32); 10] = [
    ("label", LABEL),
    ("button", BUTTON),
    ("toggle", TOGGLE),
    ("slider", SLIDER),
    ("combo", COMBO),
    ("list", LIST),
    ("text_input", TEXT_INPUT),
    ("table", TABLE),
    ("row", ROW),
    ("column", COLUMN),
];

const DISABLED: u32 = 1;
const PASSWORD: u32 = 2;
const SCHEMA_LIMIT: usize = 1024;
const TEXT_BYTE_LIMIT: usize = 255;
const ITEM_LIMIT: usize = 256;
const COLUMN_LIMIT: u32 = 16;
const BAD_ARG: &str = "BAD_ARG";
const TOO_MANY: &str = "TOO_MANY";

fn exact_u32(value: &Value) -> Option<u32> {
    u32::try_from(value.as_u64()?).ok()
}

fn exact_i32(value: &Value) -> Option<i32> {
    i32::try_from(value.as_i64()?).ok()
}

fn widget_kind(value: &Value) -> Option<u32> {
    if let Some(wanted) = value.as_str() {
        WIDGET_KINDS
            .iter()
            .find_map(|&(name, kind)| (name == wanted).then_some(kind))
    } else {
        exact_u32(value)
    }
}

fn shape_text(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| codepoint_len(text) <= SCHEMA_LIMIT)
}

/// Refuse nodes outside the advertised item schema before checking panel semantics.
pub fn widget_node_shape(index: usize, node: &Value) -> Result<(), ToolError> {
    let Some(fields) = node.as_object().filter(|fields| {
        fields.keys().all(|key| {
            matches!(
                key.as_str(),
                "kind"
                    | "id"
                    | "parent"
                    | "flags"
                    | "columns"
                    | "index"
                    | "label"
                    | "text"
                    | "value"
                    | "minimum"
                    | "maximum"
                    | "items"
            )
        }) && fields.contains_key("kind")
            && fields.contains_key("id")
    }) else {
        return Err(ToolError::new(format!(
            "widgets[{index}] must be an object with kind and id and only advertised keys; \
             consult tools/list inputSchema"
        )));
    };

    for (key, value) in fields {
        let ok = match key.as_str() {
            "kind" => widget_kind(value).is_some(),
            "value" | "minimum" | "maximum" => value.is_number(),
            "label" | "text" => value.is_null() || shape_text(value),
            "items" => {
                value.is_null()
                    || value.as_array().is_some_and(|items| {
                        items.len() <= SCHEMA_LIMIT && items.iter().all(shape_text)
                    })
            }
            "index" => exact_i32(value).is_some(),
            // Only id, parent, flags and columns remain after checking the key set.
            _ => exact_u32(value).is_some(),
        };
        if !ok {
            return Err(ToolError::new(format!(
                "widgets[{index}].{key} does not match the advertised schema"
            )));
        }
    }
    Ok(())
}

fn widget_text_problem(
    value: Option<&str>,
    name: impl Display,
    required: bool,
) -> Option<(String, &'static str)> {
    let Some(text) = value else {
        return required.then(|| {
            (
                format!(
                    "{name} is required: interactive nodes need a nonempty label (accessible name)"
                ),
                BAD_ARG,
            )
        });
    };
    if has_surrogate_stand_in(text) {
        Some((format!("{name} is not valid UTF-8"), BAD_ARG))
    } else if text.as_bytes().contains(&0) {
        Some((
            format!("{name} contains NUL; a C string ends there"),
            BAD_ARG,
        ))
    } else if text.len() > TEXT_BYTE_LIMIT {
        Some((
            format!("{name} is {} bytes; at most {TEXT_BYTE_LIMIT}", text.len()),
            TOO_MANY,
        ))
    } else if required && text.is_empty() {
        Some((
            format!("{name} must be nonempty on an interactive node (accessible name)"),
            BAD_ARG,
        ))
    } else {
        None
    }
}

#[derive(Clone, Copy)]
enum WidgetNumber {
    Integer(i128),
    Float(f64),
}

impl WidgetNumber {
    fn field(node: &Value, key: &str) -> Self {
        let Some(value) = node.get(key) else {
            return Self::Integer(0);
        };
        if let Some(integer) = value.as_u64() {
            Self::Integer(integer.into())
        } else if let Some(integer) = value.as_i64() {
            Self::Integer(integer.into())
        } else {
            // The shape check only permits JSON numbers in these fields.
            Self::Float(value.as_f64().expect("validated widget number"))
        }
    }

    fn equals_int(self, expected: i32) -> bool {
        match self {
            Self::Integer(integer) => integer == i128::from(expected),
            Self::Float(float) => float == f64::from(expected),
        }
    }

    fn at_most(self, other: Self) -> bool {
        match (self, other) {
            (Self::Integer(left), Self::Integer(right)) => left <= right,
            (Self::Float(left), Self::Float(right)) => left <= right,
            (Self::Integer(left), Self::Float(right)) => {
                cmp_integer_float(left, right) != Ordering::Greater
            }
            (Self::Float(left), Self::Integer(right)) => {
                cmp_integer_float(right, left) != Ordering::Less
            }
        }
    }
}

fn cmp_integer_float(integer: i128, float: f64) -> Ordering {
    // Truncate the float instead of rounding the integer. A saturated cast is outside
    // the i64/u64 range, so only a nonsaturating cast can tie and need a fraction check.
    integer.cmp(&(float as i128)).then_with(|| {
        // JSON floating-point numbers are finite.
        float
            .trunc()
            .partial_cmp(&float)
            .expect("finite JSON float")
    })
}

fn unsigned_field(node: &Value, key: &str) -> u32 {
    node.get(key).map_or(0, |value| {
        // A present unsigned field has passed the shape check.
        exact_u32(value).expect("validated unsigned widget field")
    })
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

/// Check all panel invariants in host order after every node has passed `widget_node_shape`.
pub fn check_widgets(nodes: &[Value]) -> Value {
    let mut findings = Vec::new();
    let mut seen = HashSet::with_capacity(nodes.len());
    let mut open_layouts = Vec::new();

    for (index, node) in nodes.iter().enumerate() {
        // The shape check requires these fields and validates their types.
        let kind = widget_kind(&node["kind"]).expect("validated widget kind");
        let id = exact_u32(&node["id"]).expect("validated widget id");
        let parent = unsigned_field(node, "parent");
        let flags = unsigned_field(node, "flags");
        let value = WidgetNumber::field(node, "value");
        let minimum = WidgetNumber::field(node, "minimum");
        let maximum = WidgetNumber::field(node, "maximum");
        let selected = node.get("index").map_or(0, |value| {
            // A present index has passed the shape check.
            exact_i32(value).expect("validated widget index")
        });
        let columns = unsigned_field(node, "columns");
        let items: &[Value] = node["items"].as_array().map_or(&[], Vec::as_slice);
        let item_count = items.len();

        let mut find = |message: String, result: &str| {
            findings.push(object([
                ("node", Value::from(index)),
                ("id", Value::from(id)),
                ("result", Value::from(result)),
                ("message", Value::String(message)),
            ]));
        };

        if !(LABEL..=COLUMN).contains(&kind) {
            find(
                format!("kind {kind} is not 1 (label) to 10 (column)"),
                BAD_ARG,
            );
        }
        if id == 0 {
            find("id must be nonzero".into(), BAD_ARG);
            seen.insert(id);
        } else if !seen.insert(id) {
            find(
                format!("id {id} repeats an earlier node's id; ids are unique within a panel"),
                BAD_ARG,
            );
        }
        if flags & !(DISABLED | PASSWORD) != 0 {
            find(
                "flags has bits other than DISABLED (1) and PASSWORD (2)".into(),
                BAD_ARG,
            );
        }
        if flags & PASSWORD != 0 && kind != TEXT_INPUT {
            find("PASSWORD applies to text_input only".into(), BAD_ARG);
        }
        if parent == 0 {
            open_layouts.clear();
        } else if let Some(position) = open_layouts.iter().position(|&ancestor| ancestor == parent)
        {
            open_layouts.truncate(position + 1);
        } else {
            find(
                format!(
                    "parent {parent} is not an open row/column ancestor: a parent precedes its children, \
                     is a row or column, and each subtree is contiguous in preorder"
                ),
                BAD_ARG,
            );
        }

        let interactive = (BUTTON..=TEXT_INPUT).contains(&kind);
        if let Some((message, result)) =
            widget_text_problem(node["label"].as_str(), "label", interactive)
        {
            find(message, result);
        }
        if kind == TEXT_INPUT {
            if let Some((message, result)) =
                widget_text_problem(node["text"].as_str(), "text", false)
            {
                find(message, result);
            }
        } else if !node["text"].is_null() {
            find(
                "text applies to text_input only; leave it null".into(),
                BAD_ARG,
            );
        }

        if !matches!(kind, TOGGLE | SLIDER) && !value.equals_int(0) {
            find(
                "value applies to toggle and slider only; leave it 0".into(),
                BAD_ARG,
            );
        }
        if kind != SLIDER && (!minimum.equals_int(0) || !maximum.equals_int(0)) {
            find(
                "minimum and maximum apply to slider only; leave them 0".into(),
                BAD_ARG,
            );
        }
        if !matches!(kind, COMBO | LIST) && !matches!(selected, 0 | -1) {
            find(
                "index applies to combo and list only; leave it 0 or -1".into(),
                BAD_ARG,
            );
        }
        if kind != TABLE && columns != 0 {
            find("columns applies to table only; leave it 0".into(), BAD_ARG);
        }
        if !matches!(kind, COMBO | LIST | TABLE) && !items.is_empty() {
            find(
                "items apply to combo, list and table only; leave them null".into(),
                BAD_ARG,
            );
        }

        if kind == TOGGLE && !(value.equals_int(0) || value.equals_int(1)) {
            find("a toggle value is 0 or 1".into(), BAD_ARG);
        }
        if kind == SLIDER && !(minimum.at_most(value) && value.at_most(maximum)) {
            find("a slider needs minimum <= value <= maximum".into(), BAD_ARG);
        }
        if item_count > ITEM_LIMIT {
            find(
                format!("{item_count} items; at most {ITEM_LIMIT}"),
                TOO_MANY,
            );
        }
        if columns > COLUMN_LIMIT {
            find(
                format!("{columns} columns; at most {COLUMN_LIMIT}"),
                TOO_MANY,
            );
        }
        // The shape pass bounds item counts to 1024, within i32 and u32.
        if matches!(kind, COMBO | LIST) && !(-1..item_count as i32).contains(&selected) {
            find(
                format!("index {selected} is not -1 or an item index ({item_count} items)"),
                BAD_ARG,
            );
        }
        if kind == TABLE && (columns == 0 || !(item_count as u32).is_multiple_of(columns)) {
            find(
                "a table needs columns > 0 and an item count divisible by columns (row-major cells)"
                    .into(),
                BAD_ARG,
            );
        }
        for (position, item) in items.iter().enumerate() {
            // The shape check requires every array item to be a string.
            let text = item.as_str().expect("validated widget item");
            if let Some((message, result)) =
                widget_text_problem(Some(text), format_args!("items[{position}]"), false)
            {
                find(message, result);
            }
        }
        if matches!(kind, ROW | COLUMN) {
            open_layouts.push(id);
        }
    }
    object([
        ("valid", Value::Bool(findings.is_empty())),
        ("node_count", Value::from(nodes.len())),
        ("findings", Value::Array(findings)),
    ])
}

#[cfg(test)]
mod tests {
    use super::{check_widgets, object, widget_node_shape, ToolError, Value};
    use sco_pyjson::{dumps, loads};

    fn parse(source: &str) -> Value {
        // Each test input and reference response is well-formed JSON.
        loads(source.as_bytes()).expect("widget fixture JSON")
    }

    fn schema_error(key: &str) -> ToolError {
        ToolError::new(format!(
            "widgets[7].{key} does not match the advertised schema"
        ))
    }

    fn assert_widgets(input: &Value, reference: &str) {
        // Each semantic fixture is a shape-valid array of nodes.
        let nodes = input.as_array().expect("widget array fixture");
        for (index, node) in nodes.iter().enumerate() {
            assert_eq!(widget_node_shape(index, node), Ok(()));
        }
        // Compare wire text so a change to the field order is visible.
        assert_eq!(dumps(&check_widgets(nodes)), dumps(&parse(reference)));
    }

    #[test]
    fn shape_refuses_bad_objects_before_the_first_bad_field() {
        for source in [
            "null",
            "[]",
            r#"{"kind":"label"}"#,
            r#"{"id":1}"#,
            r#"{"id":false,"kind":"invalid","extra":0}"#,
        ] {
            assert_eq!(
                widget_node_shape(7, &parse(source)),
                Err(ToolError::new(
                    "widgets[7] must be an object with kind and id and only advertised keys; \
                     consult tools/list inputSchema"
                )),
                "{source}"
            );
        }
        for (source, key) in [
            (r#"{"id":false,"kind":"invalid"}"#, "id"),
            (r#"{"kind":"invalid","id":false}"#, "kind"),
            (r#"{"kind":true,"id":1}"#, "kind"),
            (r#"{"kind":1.0,"id":1}"#, "kind"),
            (r#"{"kind":-1,"id":1}"#, "kind"),
            (r#"{"kind":4294967296,"id":1}"#, "kind"),
            (r#"{"kind":"label","id":-1}"#, "id"),
            (r#"{"kind":"label","id":18446744073709551616}"#, "id"),
            (r#"{"kind":"label","id":1,"parent":-1}"#, "parent"),
            (r#"{"kind":"label","id":1,"flags":1.0}"#, "flags"),
            (r#"{"kind":"label","id":1,"columns":false}"#, "columns"),
            (r#"{"kind":"label","id":1,"index":-2147483649}"#, "index"),
            (r#"{"kind":"label","id":1,"index":2147483648}"#, "index"),
            (r#"{"kind":"label","id":1,"index":0.0}"#, "index"),
            (r#"{"kind":"slider","id":1,"value":true}"#, "value"),
            (r#"{"kind":"slider","id":1,"minimum":null}"#, "minimum"),
            (r#"{"kind":"slider","id":1,"maximum":"3"}"#, "maximum"),
            (r#"{"kind":"label","id":1,"label":false}"#, "label"),
            (r#"{"kind":"text_input","id":1,"text":10}"#, "text"),
            (r#"{"kind":"list","id":1,"items":"one"}"#, "items"),
            (r#"{"kind":"list","id":1,"items":[null]}"#, "items"),
        ] {
            assert_eq!(
                widget_node_shape(7, &parse(source)),
                Err(schema_error(key)),
                "{source}"
            );
        }
        for source in [
            r#"{"kind":4294967295,"id":4294967295,"parent":4294967295,"flags":4294967295,"columns":4294967295,"index":-2147483648}"#,
            r#"{"kind":"list","id":0,"index":2147483647,"label":null,"text":null,"items":null}"#,
            r#"{"kind":"slider","id":1,"value":18446744073709551616}"#,
        ] {
            assert_eq!(widget_node_shape(7, &parse(source)), Ok(()), "{source}");
        }
    }

    #[test]
    fn shape_counts_code_points_and_items_not_bytes() {
        for count in [1024, 1025] {
            let text = || Value::String("\u{1f33f}".repeat(count));
            for (kind, key, value) in [
                ("label", "label", text()),
                ("label", "text", text()),
                ("label", "items", Value::Array(vec![text()])),
                ("list", "items", Value::Array(vec![Value::from("x"); count])),
            ] {
                let node = object([("kind", kind.into()), ("id", 1.into()), (key, value)]);
                let expected = if count == 1024 {
                    Ok(())
                } else {
                    Err(schema_error(key))
                };
                assert_eq!(widget_node_shape(7, &node), expected, "{key}, {count}");
            }
        }
    }

    #[test]
    fn reports_general_and_inapplicable_fields_in_order() {
        let input = parse(
            r#"[
                {"kind":4294967295,"id":0,"flags":7,"parent":61,"label":"\u0000","text":"\ud800","value":-0.5,"minimum":1,"maximum":-1,"index":2,"columns":17,"items":["\udfff","\u0000"]},
                {"kind":"label","id":0}
            ]"#,
        );
        assert_widgets(
            &input,
            r#"{"valid":false,"node_count":2,"findings":[
                {"node":0,"id":0,"result":"BAD_ARG","message":"kind 4294967295 is not 1 (label) to 10 (column)"},
                {"node":0,"id":0,"result":"BAD_ARG","message":"id must be nonzero"},
                {"node":0,"id":0,"result":"BAD_ARG","message":"flags has bits other than DISABLED (1) and PASSWORD (2)"},
                {"node":0,"id":0,"result":"BAD_ARG","message":"PASSWORD applies to text_input only"},
                {"node":0,"id":0,"result":"BAD_ARG","message":"parent 61 is not an open row/column ancestor: a parent precedes its children, is a row or column, and each subtree is contiguous in preorder"},
                {"node":0,"id":0,"result":"BAD_ARG","message":"label contains NUL; a C string ends there"},
                {"node":0,"id":0,"result":"BAD_ARG","message":"text applies to text_input only; leave it null"},
                {"node":0,"id":0,"result":"BAD_ARG","message":"value applies to toggle and slider only; leave it 0"},
                {"node":0,"id":0,"result":"BAD_ARG","message":"minimum and maximum apply to slider only; leave them 0"},
                {"node":0,"id":0,"result":"BAD_ARG","message":"index applies to combo and list only; leave it 0 or -1"},
                {"node":0,"id":0,"result":"BAD_ARG","message":"columns applies to table only; leave it 0"},
                {"node":0,"id":0,"result":"BAD_ARG","message":"items apply to combo, list and table only; leave them null"},
                {"node":0,"id":0,"result":"TOO_MANY","message":"17 columns; at most 16"},
                {"node":0,"id":0,"result":"BAD_ARG","message":"items[0] is not valid UTF-8"},
                {"node":0,"id":0,"result":"BAD_ARG","message":"items[1] contains NUL; a C string ends there"},
                {"node":1,"id":0,"result":"BAD_ARG","message":"id must be nonzero"}
            ]}"#,
        );
    }

    #[test]
    fn validates_label_text_and_items_in_utf8_order() {
        let source = r#"[
            {"kind":"button","id":1},
            {"kind":"toggle","id":2,"label":""},
            {"kind":"text_input","id":3,"label":"\u0000\ud800","text":"\u0000{long}"},
            {"kind":"text_input","id":4,"label":"{long}","text":"\udfff"},
            {"kind":"combo","id":5,"label":"Pick","index":-1,"items":["\ud800","\u0000","{long}"]}
        ]"#
        .replace("{long}", &"\u{e9}".repeat(128));
        assert_widgets(
            &parse(&source),
            r#"{"valid":false,"node_count":5,"findings":[
                {"node":0,"id":1,"result":"BAD_ARG","message":"label is required: interactive nodes need a nonempty label (accessible name)"},
                {"node":1,"id":2,"result":"BAD_ARG","message":"label must be nonempty on an interactive node (accessible name)"},
                {"node":2,"id":3,"result":"BAD_ARG","message":"label is not valid UTF-8"},
                {"node":2,"id":3,"result":"BAD_ARG","message":"text contains NUL; a C string ends there"},
                {"node":3,"id":4,"result":"TOO_MANY","message":"label is 256 bytes; at most 255"},
                {"node":3,"id":4,"result":"BAD_ARG","message":"text is not valid UTF-8"},
                {"node":4,"id":5,"result":"BAD_ARG","message":"items[0] is not valid UTF-8"},
                {"node":4,"id":5,"result":"BAD_ARG","message":"items[1] contains NUL; a C string ends there"},
                {"node":4,"id":5,"result":"TOO_MANY","message":"items[2] is 256 bytes; at most 255"}
            ]}"#,
        );
    }

    #[test]
    fn reports_kind_specific_limits_and_indices() {
        let mut input = parse(
            r#"[
                {"id":1,"kind":"toggle","label":"Switch","value":2},
                {"id":2,"kind":"slider","label":"Range","minimum":1,"value":0.5,"maximum":2},
                {"id":3,"kind":"combo","label":"Choose","index":1,"items":["One"]},
                {"id":4,"kind":"list","label":"List"},
                {"id":5,"kind":"table","columns":17},
                {"id":6,"kind":"table","items":[]},
                {"id":7,"kind":"list","label":"List","index":-2,"items":["One"]}
            ]"#,
        );
        input[4]["items"] = Value::Array(vec![Value::from("Cell"); 257]);
        assert_widgets(
            &input,
            r#"{"valid":false,"node_count":7,"findings":[
                {"node":0,"id":1,"result":"BAD_ARG","message":"a toggle value is 0 or 1"},
                {"node":1,"id":2,"result":"BAD_ARG","message":"a slider needs minimum <= value <= maximum"},
                {"node":2,"id":3,"result":"BAD_ARG","message":"index 1 is not -1 or an item index (1 items)"},
                {"node":3,"id":4,"result":"BAD_ARG","message":"index 0 is not -1 or an item index (0 items)"},
                {"node":4,"id":5,"result":"TOO_MANY","message":"257 items; at most 256"},
                {"node":4,"id":5,"result":"TOO_MANY","message":"17 columns; at most 16"},
                {"node":4,"id":5,"result":"BAD_ARG","message":"a table needs columns > 0 and an item count divisible by columns (row-major cells)"},
                {"node":5,"id":6,"result":"BAD_ARG","message":"a table needs columns > 0 and an item count divisible by columns (row-major cells)"},
                {"node":6,"id":7,"result":"BAD_ARG","message":"index -2 is not -1 or an item index (1 items)"}
            ]}"#,
        );
    }

    #[test]
    fn compares_slider_numbers_without_rounding_integers() {
        let input = parse(
            r#"[
                {"kind":"slider","id":1,"label":"A","minimum":9007199254740993,"value":9007199254740992.0,"maximum":9007199254740994},
                {"kind":"slider","id":2,"label":"B","minimum":9007199254740992.0,"value":9007199254740993,"maximum":9007199254740992.0},
                {"kind":"slider","id":3,"label":"C","minimum":-9007199254740993,"value":-9007199254740992.0,"maximum":-9007199254740993},
                {"kind":"slider","id":4,"label":"D","minimum":18446744073709551615,"value":18446744073709551616.0,"maximum":18446744073709551615},
                {"kind":"slider","id":5,"label":"E","minimum":-9223372036854775808,"value":-9223372036854775808.0,"maximum":-9223372036854775808},
                {"kind":"slider","id":6,"label":"F","minimum":-0.5,"value":0,"maximum":0.5},
                {"kind":"slider","id":7,"label":"G","minimum":0.5,"value":0,"maximum":1},
                {"kind":"slider","id":8,"label":"H","minimum":-1,"value":0,"maximum":-0.5},
                {"kind":"slider","id":9,"label":"I","minimum":-1e300,"value":18446744073709551615,"maximum":1e300},
                {"kind":"slider","id":10,"label":"J","minimum":-0.0,"value":0,"maximum":-0.0},
                {"kind":"slider","id":11,"label":"K","value":18446744073709551616,"maximum":18446744073709551616.0}
            ]"#,
        );
        assert_widgets(
            &input,
            r#"{"valid":false,"node_count":11,"findings":[
                {"node":0,"id":1,"result":"BAD_ARG","message":"a slider needs minimum <= value <= maximum"},
                {"node":1,"id":2,"result":"BAD_ARG","message":"a slider needs minimum <= value <= maximum"},
                {"node":2,"id":3,"result":"BAD_ARG","message":"a slider needs minimum <= value <= maximum"},
                {"node":3,"id":4,"result":"BAD_ARG","message":"a slider needs minimum <= value <= maximum"},
                {"node":6,"id":7,"result":"BAD_ARG","message":"a slider needs minimum <= value <= maximum"},
                {"node":7,"id":8,"result":"BAD_ARG","message":"a slider needs minimum <= value <= maximum"}
            ]}"#,
        );
    }

    #[test]
    fn accepts_nested_rows_and_columns() {
        let mut input = parse(
            r#"[
                {"kind":"row","id":1},
                {"kind":10,"id":2,"parent":1},
                {"kind":"row","id":3,"parent":2},
                {"kind":"button","id":4,"parent":3,"label":" "},
                {"kind":"toggle","id":5,"parent":2,"label":"On","value":1.0},
                {"kind":"slider","id":6,"parent":1,"label":"Level","minimum":-1,"value":-0.0,"maximum":1.5},
                {"kind":"text_input","id":7,"parent":1,"label":"Name","flags":3},
                {"kind":"table","id":8,"parent":1,"columns":2,"items":["x",""]},
                {"kind":"combo","id":9,"parent":1,"label":"Pick","items":["one"],"index":0},
                {"kind":"list","id":10,"parent":1,"label":"Choose","items":null,"index":-1},
                {"kind":"label","id":11,"label":null,"items":[],"index":-1},
                {"kind":"table","id":12,"columns":16},
                {"kind":"table","id":13,"columns":1}
            ]"#,
        );
        input[6]["text"] = Value::from("\u{e9}".repeat(127) + "x");
        input[11]["items"] = Value::Array(vec![Value::from(""); 256]);
        assert_widgets(&input, r#"{"valid":true,"node_count":13,"findings":[]}"#);
        assert_widgets(
            &parse("[]"),
            r#"{"valid":true,"node_count":0,"findings":[]}"#,
        );
    }

    #[test]
    fn bad_parents_keep_the_stack_and_duplicates_use_its_first_entry() {
        let input = parse(
            r#"[
                {"kind":"row","id":1,"parent":1},
                {"kind":"column","id":2,"parent":1},
                {"kind":"row","id":3,"parent":90},
                {"kind":"label","id":4,"parent":3},
                {"kind":"label","id":5,"parent":2},
                {"kind":"row","id":1,"parent":2},
                {"kind":"label","id":6,"parent":1},
                {"kind":"label","id":7,"parent":2},
                {"kind":"label","id":8,"parent":6},
                {"kind":"column","id":9},
                {"kind":"label","id":10,"parent":1},
                {"kind":"label","id":11,"parent":12},
                {"kind":"row","id":12,"parent":9},
                {"kind":"label","id":13,"parent":12}
            ]"#,
        );
        assert_widgets(
            &input,
            r#"{"valid":false,"node_count":14,"findings":[
                {"node":0,"id":1,"result":"BAD_ARG","message":"parent 1 is not an open row/column ancestor: a parent precedes its children, is a row or column, and each subtree is contiguous in preorder"},
                {"node":2,"id":3,"result":"BAD_ARG","message":"parent 90 is not an open row/column ancestor: a parent precedes its children, is a row or column, and each subtree is contiguous in preorder"},
                {"node":5,"id":1,"result":"BAD_ARG","message":"id 1 repeats an earlier node's id; ids are unique within a panel"},
                {"node":7,"id":7,"result":"BAD_ARG","message":"parent 2 is not an open row/column ancestor: a parent precedes its children, is a row or column, and each subtree is contiguous in preorder"},
                {"node":8,"id":8,"result":"BAD_ARG","message":"parent 6 is not an open row/column ancestor: a parent precedes its children, is a row or column, and each subtree is contiguous in preorder"},
                {"node":10,"id":10,"result":"BAD_ARG","message":"parent 1 is not an open row/column ancestor: a parent precedes its children, is a row or column, and each subtree is contiguous in preorder"},
                {"node":11,"id":11,"result":"BAD_ARG","message":"parent 12 is not an open row/column ancestor: a parent precedes its children, is a row or column, and each subtree is contiguous in preorder"}
            ]}"#,
        );
    }
}
