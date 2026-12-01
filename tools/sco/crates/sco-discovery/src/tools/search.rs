// SPDX-License-Identifier: GPL-3.0-only
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashSet;

use crate::core::{casefold, is_word, py_isspace, round, split, Map, ToolError, Value};
use crate::registry::Discovery;

const SEARCH_HINT: &str = "No contract matched. Try fewer or simpler words (one or two key words), drop the language or service \
                           filter, or call list_services to find a service name.";
const STOP_WORDS: &[&str] = &[
    "a", "an", "the", "to", "of", "and", "or", "in", "on", "for", "with", "by", "how", "do",
    "does", "i", "my", "is", "it", "be", "can",
];
const EXACT_BONUS: u64 = 100_000;
const COVERAGE_BONUS: f64 = 1000.0;

type Fields = [(String, f64); 5];

struct SearchFields(Vec<Fields>);

impl SearchFields {
    fn build(d: &Discovery) -> Self {
        Self(
            d.catalogue()
                .records()
                .iter()
                .map(|record| {
                    [
                        (casefold(text(&record["symbol"])), 100.0),
                        (casefold(text(&record["id"])), 90.0),
                        (casefold(text(&record["service"])), 50.0),
                        (aliases(record), 40.0),
                        (casefold(text(&record["purpose"])), 10.0),
                    ]
                })
                .collect(),
        )
    }
}

fn text(value: &Value) -> &str {
    // The catalogue and argument schemas have already validated these string fields.
    value.as_str().expect("validated search text")
}

fn workflow_alias(symbol: &str) -> Option<&'static str> {
    // These are discovery phrases, not additional contract records.
    Some(match symbol {
        "sc_world_control_v1.raycast_filtered" => "building preview aim filtered ray",
        "sc_world_control_v1.camera_acquire" => "building preview camera acquire",
        "sc_world_control_v1.camera_step" => "building preview camera step",
        "sc_world_control_v1.camera_release" => "building preview camera cleanup",
        "sc_prefabs_v1.spawn" => "building preview prefab spawn",
        "sc_entities_v1.spawn" => "building preview entity spawn",
        "sc_entities_v1.set_transform" => "building preview move transform",
        "sc_entities_v1.despawn" => "building preview cleanup removal",
        "sc_owned_v1.retain_build" => "building preview placement retain",
        "sc_owned_v1.remove_build" => "building preview placement removal",
        "sc_spawn_service_v1.class_exists" => "building preview entity class lookup",
        "sc_world_v1.camera" => "building preview camera read",
        "sc_world_v1.raycast" => "building preview ground raycast",
        "sc_spatial_v1.player_pose" => "building preview player pose",
        "sc_spatial_v1.world_to_local" | "sc_spatial_v1.local_to_world" => {
            "building preview coordinate conversion"
        }
        _ => return None,
    })
}

fn python_ordinal(ch: char) -> u32 {
    // The JSON codec carries lone surrogate units as scalars at the end of plane 16.
    if sco_pyjson::is_surrogate_stand_in(ch) {
        0xd800 + (u32::from(ch) - 0x10f800)
    } else {
        u32::from(ch)
    }
}

fn python_cmp(left: &str, right: &str) -> Ordering {
    left.chars()
        .map(python_ordinal)
        .cmp(right.chars().map(python_ordinal))
}

fn evidence_aliases<'a>(token: &'a str, names: &mut HashSet<&'a str>) {
    // \b([A-Za-z_]\w*)\s*\( starts only at the beginning of a Python word.
    let mut chars = token.char_indices().peekable();
    while let Some((start, first)) = chars.find(|&(_, ch)| is_word(ch)) {
        while chars.next_if(|&(_, ch)| is_word(ch)).is_some() {}
        if !first.is_ascii_alphabetic() && first != '_' {
            continue;
        }
        let end = chars.peek().map_or(token.len(), |&(index, _)| index);
        while chars.next_if(|&(_, ch)| py_isspace(ch)).is_some() {}
        if chars.next_if(|&(_, ch)| ch == '(').is_some() {
            names.insert(&token[start..end]);
        }
    }
}

fn aliases(record: &Value) -> String {
    let symbol = text(&record["symbol"]);
    let member = symbol.rsplit_once('.').map_or(symbol, |(_, member)| member);
    let id = text(&record["id"]);
    let alias_id = if id.contains('-') {
        Cow::Owned(id.replace('-', "_"))
    } else {
        Cow::Borrowed(id)
    };
    let mut names = HashSet::from([member, alias_id.as_ref()]);
    names.extend(workflow_alias(symbol));
    // Catalogue validation requires an object of mappings with an evidence array in every one.
    let mappings = record["language_mappings"]
        .as_object()
        .expect("validated language mappings");
    for mapping in mappings.values() {
        let evidence = mapping["evidence"].as_array().expect("validated evidence");
        for item in evidence {
            evidence_aliases(text(&item["token"]), &mut names);
        }
    }
    let mut names: Vec<_> = names.into_iter().collect();
    names.sort_unstable_by(|left, right| python_cmp(left, right));
    casefold(&names.join(" "))
}

fn normalize_query(folded: &str) -> Cow<'_, str> {
    let mut words = split(folded).peekable();
    let Some(first) = words.next() else {
        return Cow::Borrowed("");
    };
    if words.peek().is_none() {
        return Cow::Borrowed(first);
    }
    let mut query = String::with_capacity(folded.len());
    query.push_str(first);
    for word in words {
        query.push(' ');
        query.push_str(word);
    }
    Cow::Owned(query)
}

fn any_field_contains(fields: &Fields, term: &str) -> bool {
    fields.iter().any(|(text, _)| text.contains(term))
}

fn term_rarities<'a>(query: &'a str, all_fields: &[Fields]) -> Vec<(&'a str, f64)> {
    let total = all_fields.len().max(1) as f64;
    let mut seen = HashSet::new();
    split(query)
        .filter(|term| !STOP_WORDS.contains(term) && seen.insert(*term))
        .map(|term| {
            let found = all_fields
                .iter()
                .filter(|fields| any_field_contains(fields, term))
                .count();
            let rarity = if found == 0 {
                0.0
            } else {
                // CPython calls libm pow, which need not round like a multiplication.
                // Keep LLVM from replacing pow(x, 2) with x*x (e.g. total 123, found 58).
                (1.0 + total / found as f64)
                    .ln()
                    .powf(std::hint::black_box(2.0))
            };
            (term, rarity)
        })
        .collect()
}

fn ascii_word(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit()
}

fn term_match(term: &str, text: &str) -> u32 {
    let bytes = text.as_bytes();
    let mut offset = 0;
    let mut best = 0;
    while let Some(relative) = text[offset..].find(term) {
        let start = offset + relative;
        let end = start + term.len();
        if start == 0 || !ascii_word(bytes[start - 1]) {
            if end == bytes.len() || !ascii_word(bytes[end]) {
                return 4;
            }
            best = 3;
        } else {
            best = best.max(1);
        }
        // Terms from split() are nonempty. Overlaps may have different word boundaries.
        offset = start
            + term
                .chars()
                .next()
                .expect("nonempty search term")
                .len_utf8();
    }
    best
}

fn sum_weights(weights: impl Iterator<Item = f64>) -> f64 {
    // CPython sum() carries a rounding correction; our summands are finite and nonnegative.
    let mut sum = 0.0;
    let mut correction = 0.0;
    for weight in weights {
        let next = sum + weight;
        correction += if sum >= weight {
            (sum - next) + weight
        } else {
            (weight - next) + sum
        };
        sum = next;
    }
    sum + correction
}

fn search_score(query: &str, terms: &[(&str, f64)], fields: &Fields) -> Result<u64, ToolError> {
    let exact = query == fields[0].0.as_str() || query == fields[1].0.as_str();
    if terms.is_empty() {
        return Ok(if exact { EXACT_BONUS } else { 0 });
    }

    let mut score = 0.0;
    for (text, weight) in fields {
        if query == text.as_str() {
            score += weight * 3.0;
        } else if text.contains(query) {
            score += weight * 2.0;
        }
        score += weight
            * sum_weights(
                terms
                    .iter()
                    .map(|&(term, rarity)| f64::from(term_match(term, text)) * rarity),
            );
    }
    if score != 0.0 {
        score +=
            COVERAGE_BONUS
                * sum_weights(terms.iter().filter_map(|&(term, rarity)| {
                    any_field_contains(fields, term).then_some(rarity)
                }));
    }
    if exact {
        score += EXACT_BONUS as f64;
    }
    // Nonnegative scores fit in u64 under the catalogue and query size limits.
    Ok(round(score)? as u64)
}

pub fn search_api(d: &Discovery, args: &Map) -> Result<Value, ToolError> {
    let folded = casefold(text(&args["query"]));
    let query = normalize_query(&folded);
    let search_fields = d.ext(SearchFields::build);
    let terms = term_rarities(&query, &search_fields.0);
    let service = args.get("service").map(text);
    let language = args.get("language").map(text);

    let mut hits = Vec::new();
    for (record, fields) in d.catalogue().records().iter().zip(&search_fields.0) {
        if service.is_some_and(|service| text(&record["service"]) != service) {
            continue;
        }
        if language.is_some_and(|language| {
            text(&record["language_mappings"][language]["status"]) == "unsupported"
        }) {
            continue;
        }
        let score = search_score(&query, &terms, fields)?;
        if score != 0 {
            hits.push((score, text(&record["id"]), record));
        }
    }
    hits.sort_unstable_by(|(left_score, left_id, _), (right_score, right_id, _)| {
        right_score
            .cmp(left_score)
            .then_with(|| python_cmp(left_id, right_id))
    });
    let limit = args.get("limit").map_or(10, |limit| {
        // The registry validates the optional limit as an integer from 1 to 50.
        limit.as_u64().expect("validated search limit") as usize
    });
    let total_matches = hits.len();
    let records = hits
        .into_iter()
        .take(limit)
        .map(|(score, _, record)| {
            let mut hit = Map::with_capacity(5);
            for key in ["id", "symbol", "service", "purpose"] {
                hit.insert(key.to_owned(), record[key].clone());
            }
            hit.insert("score".to_owned(), score.into());
            Value::Object(hit)
        })
        .collect();
    let mut result = Map::with_capacity(if total_matches == 0 { 4 } else { 3 });
    result.insert("records".to_owned(), Value::Array(records));
    result.insert("total_matches".to_owned(), total_matches.into());
    result.insert("limit".to_owned(), limit.into());
    if total_matches == 0 {
        result.insert("hint".to_owned(), SEARCH_HINT.into());
    }
    Ok(Value::Object(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::testing::{catalogue_fixture, discovery};
    use serde_json::json;

    fn entrypoint_template(catalogue: &Value) -> Value {
        let mut template = catalogue["records"][0].clone();
        template["kind"] = "entrypoint".into();
        for key in ["table", "member_extent", "table_size"] {
            template[key] = Value::Null;
        }
        for language in ["c", "cpp", "csharp", "lua"] {
            template["language_mappings"][language] = json!({
                "status": "direct",
                "evidence": [{"path": "sample.h", "token": "Plain"}],
            });
        }
        template
    }

    fn record(template: &Value, id: &str, symbol: &str, service: &str, purpose: &str) -> Value {
        let mut value = template.clone();
        value["id"] = id.into();
        value["symbol"] = symbol.into();
        value["service"] = service.into();
        value["purpose"] = purpose.into();
        value
    }

    fn fixture() -> Discovery {
        let mut catalogue = catalogue_fixture();
        let template = entrypoint_template(&catalogue);
        let mut zeta = record(
            &template,
            "zeta-slot",
            "crate.first",
            "orchard",
            "Sort the pears; Straße.",
        );
        zeta["language_mappings"]["csharp"]["evidence"][0]["token"] =
            "ArrangeÉ\u{1c}( 6ArrangeÉ( éOmit( _Ripe  (".into();
        let mut alpha = record(
            &template,
            "alpha-slot",
            "crate.second",
            "orchard",
            "Sort the pears; STRASSE.",
        );
        alpha["language_mappings"]["lua"]["status"] = "restricted".into();
        let mut amber = record(
            &template,
            "amber-slot",
            "tray.first",
            "pantry",
            "Sorting pearsauce.",
        );
        amber["language_mappings"]["lua"]["status"] = "unsupported".into();
        let mut other = record(
            &template,
            "other-slot",
            "crate.extra",
            "orchard",
            "Handsort apple. Épearsé. xa-a-a_.",
        );
        other["language_mappings"]["lua"]["status"] = "unsupported".into();
        catalogue["records"] = Value::Array(vec![
            zeta,
            alpha,
            amber,
            record(
                &template,
                "and",
                "tray.filler",
                "pantry",
                "Manual operation.",
            ),
            other,
        ]);
        discovery(&catalogue, None)
    }

    fn search(d: &Discovery, args: Value) -> Value {
        // Tests supply schema-valid argument objects; searches do not use external inputs.
        search_api(d, args.as_object().expect("object arguments")).expect("search result")
    }

    fn ranks(result: &Value) -> Vec<(&str, u64)> {
        // Tests inspect successful results, which contain a records array of scored hits.
        result["records"]
            .as_array()
            .expect("search records")
            .iter()
            .map(|hit| {
                (
                    text(&hit["id"]),
                    hit["score"].as_u64().expect("integer score"),
                )
            })
            .collect()
    }

    // Scores and wire shapes below come from the Python server's search functions.
    #[test]
    fn ranks_a_phrase_and_breaks_ties_by_id() {
        let d = fixture();
        let result = search(&d, json!({"query": "  Sort\u{1c}the\u{a0} PEARS  "}));
        assert_eq!(
            ranks(&result),
            [
                ("alpha-slot", 1388),
                ("zeta-slot", 1388),
                ("amber-slot", 1355),
                ("other-slot", 1348),
            ],
        );
        assert_eq!(result["total_matches"], Value::from(4));
        assert_eq!(result["limit"], Value::from(10));
        assert!(result.get("hint").is_none());

        assert_eq!(
            ranks(&search(&d, json!({"query": "sort pears sort"}))),
            [
                ("alpha-slot", 1368),
                ("zeta-slot", 1368),
                ("amber-slot", 1355),
                ("other-slot", 1348),
            ],
        );
    }

    #[test]
    fn filters_without_changing_rarity_and_counts_before_limiting() {
        let d = fixture();
        let result = search(
            &d,
            json!({"query": "Sort the pears", "language": "lua", "service": "orchard", "limit": 1}),
        );
        assert_eq!(
            sco_pyjson::dumps(&result),
            concat!(
                r#"{"records":[{"id":"alpha-slot","symbol":"crate.second","#,
                r#""service":"orchard","purpose":"Sort the pears; STRASSE.","score":1388}],"#,
                r#""total_matches":2,"limit":1}"#,
            ),
        );
    }

    #[test]
    fn only_empty_results_get_the_hint() {
        let d = fixture();
        for args in [
            json!({"query": "to how and"}),
            json!({"query": "Sort the pears", "service": "ORCHARD"}),
            json!({"query": "a-a", "language": "lua"}),
            json!({"query": "omit"}),
        ] {
            assert_eq!(
                sco_pyjson::dumps(&search(&d, args)),
                concat!(
                    r#"{"records":[],"total_matches":0,"limit":10,"hint":"No contract matched. "#,
                    "Try fewer or simpler words (one or two key words), drop the language or service ",
                    r#"filter, or call list_services to find a service name."}"#,
                ),
            );
        }
    }

    #[test]
    fn scores_exact_ids_casefolded_text_aliases_and_overlapping_terms() {
        let d = fixture();
        for (query, expected) in [
            ("  And  ", &[("and", 100_000)][..]),
            ("ZETA-SLOT", &[("zeta-slot", 104_636)][..]),
            (
                "\u{a0}STRAẞE\u{202f}",
                &[("alpha-slot", 1652), ("zeta-slot", 1652)][..],
            ),
            ("arrangeé", &[("zeta-slot", 3804)][..]),
            ("ARRANGEÉ _ripe", &[("zeta-slot", 7528)][..]),
            ("zeta_slot", &[("zeta-slot", 3804)][..]),
            ("crate.first", &[("zeta-slot", 104_795)][..]),
            ("_Ripe", &[("zeta-slot", 3804)][..]),
            ("a-a", &[("other-slot", 3359)][..]),
        ] {
            assert_eq!(
                ranks(&search(&d, json!({"query": query}))),
                expected,
                "{query:?}"
            );
        }
    }

    #[test]
    fn sorts_ids_and_aliases_by_python_code_points() {
        let mut catalogue = catalogue_fixture();
        let template = entrypoint_template(&catalogue);
        // The codec carries this valid JSON escape as a surrogate stand-in.
        let surrogate = sco_pyjson::loads(br#""\ud800""#).expect("surrogate string");
        let surrogate = text(&surrogate);
        catalogue["records"] = Value::Array(vec![
            record(
                &template,
                "\u{e000}",
                &format!("fixture.{surrogate}"),
                "supplies",
                "Widget.",
            ),
            record(&template, surrogate, "fixture.test", "supplies", "Widget."),
        ]);
        let d = discovery(&catalogue, None);
        assert_eq!(
            ranks(&search(&d, json!({"query": "widget"}))),
            [(surrogate, 520), ("\u{e000}", 520)],
        );
        assert_eq!(
            ranks(&search(
                &d,
                json!({"query": format!("{surrogate} \u{e000}")})
            )),
            [("\u{e000}", 2704), (surrogate, 730)],
        );
    }

    #[test]
    fn rounds_half_scores_to_even() {
        let fields = [
            ("fixture.value".to_owned(), 100.0),
            ("arbitrary".to_owned(), 90.0),
            ("supplies".to_owned(), 50.0),
            ("arbitrary value".to_owned(), 40.0),
            ("pears".to_owned(), 10.0),
        ];
        for (rarity, expected) in [(1.0 / 32.0, 32), (3.0 / 32.0, 98)] {
            // Those rarities yield raw scores of 32.5 and 97.5.
            let score = search_score("the pears", &[("pears", rarity)], &fields);
            assert_eq!(score, Ok(expected));
        }
    }
}
