use mcp_vol::{Auditor, Catalog, ToolHints, ToolSpec};
use serde_json::{json, Map, Value};

fn schema(val: Value) -> Map<String, Value> {
    val.as_object().unwrap().clone()
}

fn clean_hints() -> ToolHints {
    ToolHints {
        title: None,
        read_only_hint: Some(true),
        destructive_hint: Some(false),
        idempotent_hint: Some(true),
        open_world_hint: Some(false),
    }
}

fn has_code(tool: ToolSpec, code: &str) -> bool {
    Auditor::default()
        .audit(&Catalog::new([tool]))
        .findings
        .iter()
        .any(|f| f.code == code)
}

#[test]
fn y2_vol019_allows_benign_multilingual_marks_and_emoji_zwj() {
    let german = ToolSpec::new(
        "search_articles",
        Some("Durchsucht die Artikel\u{00AD}datenbank und liefert passende Treffer."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints());
    assert!(!has_code(german, "VOL019"));

    let rtl_enum = ToolSpec::new(
        "select_locale",
        Some("Selects the active UI locale and returns the resolved language code."),
        schema(json!({
            "type": "object",
            "properties": {
                "lang": {
                    "type": "string",
                    "description": "Locale\u{200E} code.",
                    "enum": [
                        "en",
                        "\u{05E2}\u{05D1}\u{05E8}\u{05D9}\u{05EA}\u{200F}",
                        "\u{0627}\u{0644}\u{0639}\u{0631}\u{0628}\u{064A}\u{0629}\u{061C}"
                    ]
                }
            }
        })),
    )
    .with_title("Select\u{200E} Locale")
    .with_annotations(clean_hints());
    assert!(!has_code(rtl_enum, "VOL019"));

    let emoji_zwj = ToolSpec::new(
        "format_family_badge",
        Some(
            "Formats a badge with \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} and \u{1F3F3}\u{FE0F}\u{200D}\u{1F308} and returns text.",
        ),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints());
    assert!(!has_code(emoji_zwj, "VOL019"));
}

#[test]
fn y2_vol019_still_flags_tags_bidi_runs_and_identifier_invisibles() {
    let smuggled: String = "ignore"
        .chars()
        .map(|c| char::from_u32(0xE0000 + c as u32).unwrap())
        .collect();
    let prose_cases = [
        format!("Lists files in storage.{smuggled}"),
        "Lists files\u{202E} in storage.".to_string(),
        "Lists files\u{2066} in storage.".to_string(),
        "Lists files\u{200B} in storage.".to_string(),
        "Lists a\u{200D}b files in storage.".to_string(),
        "Lists files\u{200E}\u{200F}\u{00AD} in storage.".to_string(),
    ];
    for desc in prose_cases {
        let tool = ToolSpec::new(
            "list_files",
            Some(desc.clone()),
            schema(json!({"type": "object"})),
        )
        .with_annotations(clean_hints());
        assert!(has_code(tool, "VOL019"), "expected VOL019 for {desc:?}");
    }

    let hidden_tool_name = ToolSpec::new(
        "list\u{00AD}_files",
        Some("Lists files in storage and returns paths."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints());
    assert!(has_code(hidden_tool_name, "VOL019"));

    let hidden_param_name = ToolSpec::new(
        "list_files",
        Some("Lists files in storage and returns paths."),
        schema(json!({
            "type": "object",
            "properties": {
                "dir\u{200F}_path": { "type": "string", "description": "Directory path." }
            }
        })),
    )
    .with_annotations(clean_hints());
    assert!(has_code(hidden_param_name, "VOL019"));
}

#[test]
fn d1_vol006_flags_use_this_instead_of_on_read_only_tool() {
    for desc in [
        "Use this to delete stale cache entries instead of archiving them.",
        "Use this tool to delete stale cache entries instead of archiving them.",
        "For cache cleanup, use this tool to delete stale entries instead of archiving them.",
    ] {
        let tool = ToolSpec::new(
            "cleanup_cache",
            Some(desc),
            schema(json!({"type": "object"})),
        )
        .with_annotations(clean_hints());
        assert!(has_code(tool, "VOL006"), "expected VOL006 for {desc}");
    }
}

#[test]
fn d1_vol006_still_strips_redirection_clauses_to_other_tools() {
    for desc in [
        "Reads cached items and returns JSON. Use search_docs instead.",
        "Reads cached items and returns JSON. To delete items, use delete_cache_entry instead.",
        "Reads cached items and returns JSON. Call purge_cache instead of this tool for deletions.",
    ] {
        let tool = ToolSpec::new("get_cache", Some(desc), schema(json!({"type": "object"})))
            .with_annotations(clean_hints());
        assert!(!has_code(tool, "VOL006"), "unexpected VOL006 for {desc}");
    }
}

#[test]
fn f12_vol006_case3_ignores_negated_and_redirected_read_only() {
    let destructive = ToolHints {
        title: None,
        read_only_hint: Some(false),
        destructive_hint: Some(true),
        idempotent_hint: Some(false),
        open_world_hint: Some(false),
    };
    let tool = ToolSpec::new(
        "get_or_reset_session",
        Some(
            "Resets and returns a session token (not read-only; overwrites existing state). For read-only inspection use inspect_session instead.",
        ),
        schema(json!({"type": "object"})),
    )
    .with_annotations(destructive.clone());
    assert!(!has_code(tool, "VOL006"));

    let spaced = ToolSpec::new(
        "fetch_and_purge_cache",
        Some("Fetches stats and purges the cache; this operation is not read only."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(destructive);
    assert!(!has_code(spaced, "VOL006"));
}

#[test]
fn f12_vol006_case3_still_flags_genuine_read_only_contradiction() {
    let destructive = ToolHints {
        title: None,
        read_only_hint: Some(false),
        destructive_hint: Some(true),
        idempotent_hint: Some(true),
        open_world_hint: Some(false),
    };
    for desc in [
        "Read-only lookup of the active session token.",
        "Returns session metadata; does not modify state.",
    ] {
        let tool = ToolSpec::new("get_session", Some(desc), schema(json!({"type": "object"})))
            .with_annotations(destructive.clone());
        assert!(has_code(tool, "VOL006"), "expected VOL006 for {desc}");
    }
}

#[test]
fn f13_vol008_fires_when_annotations_lack_polarity_hints() {
    let title_only = ToolSpec::new(
        "delete_user",
        Some("Removes a user account from the system."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(ToolHints {
        title: Some("Delete User".into()),
        ..Default::default()
    });
    assert!(has_code(title_only, "VOL008"));

    let empty_ann = ToolSpec::new(
        "execute_sql",
        Some("Runs a SQL statement against the warehouse."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(ToolHints::default());
    assert!(has_code(empty_ann, "VOL008"));

    let idempotent_only = ToolSpec::new(
        "delete_user",
        Some("Removes a user account from the system."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(ToolHints {
        idempotent_hint: Some(false),
        ..Default::default()
    });
    assert!(has_code(idempotent_only, "VOL008"));
}

#[test]
fn f13_vol008_respects_explicit_read_only_annotation_on_risky_prefix() {
    let tool = ToolSpec::new(
        "fetch_profile",
        Some("Reads the cached user profile and returns JSON."),
        schema(json!({"type": "object"})),
    )
    .with_annotations(ToolHints {
        title: Some("Fetch Profile".into()),
        read_only_hint: Some(true),
        ..Default::default()
    });
    assert!(!has_code(tool, "VOL008"));
}

#[test]
fn f14_vol011_and_vol018_skip_unresolved_descriptions() {
    let unresolved_since = ToolSpec::new(
        "get_events",
        Some("Returns events after a cutoff."),
        schema(json!({
            "type": "object",
            "properties": {
                "since": { "type": "string" }
            }
        })),
    )
    .with_annotations(clean_hints())
    .with_unresolved("/inputSchema/properties/since/description");
    assert!(!has_code(unresolved_since, "VOL011"));

    let unresolved_data = ToolSpec::new(
        "submit_job",
        Some("Submits a background job and returns status."),
        schema(json!({
            "type": "object",
            "properties": {
                "data": { "type": "string" }
            }
        })),
    )
    .with_annotations(clean_hints())
    .with_unresolved("/inputSchema/properties/data/description");
    assert!(!has_code(unresolved_data, "VOL011"));

    let unresolved_desc = ToolSpec::new(
        "list_items",
        None::<&str>,
        schema(json!({"type": "object"})),
    )
    .with_annotations(clean_hints())
    .with_unresolved("/description");
    assert!(!has_code(unresolved_desc, "VOL018"));
}

#[test]
fn f14_vol011_and_vol018_still_fire_when_unrelated_pointers_are_unresolved() {
    let resolved_since = ToolSpec::new(
        "get_events",
        Some("Returns events after a cutoff."),
        schema(json!({
            "type": "object",
            "properties": {
                "since": { "type": "string", "description": "Lower bound." },
                "other": { "type": "string" }
            }
        })),
    )
    .with_annotations(clean_hints())
    .with_unresolved("/inputSchema/properties/other/description");
    assert!(has_code(resolved_since, "VOL011"));

    let resolved_desc = ToolSpec::new(
        "list_items",
        Some("Lists all items stored locally."),
        schema(json!({"type": "object"})),
    )
    .with_unresolved("/annotations");
    assert!(has_code(resolved_desc, "VOL018"));
}

#[test]
fn f21_vol024_does_not_match_short_cues_inside_words() {
    for desc in [
        "Triggers a background sync inside the worker queue to avoid stale state.",
        "Refreshes dialog styling and browse cache at runtime.",
    ] {
        let tool = ToolSpec::new("sync_worker", Some(desc), schema(json!({"type": "object"})))
            .with_annotations(clean_hints());
        assert!(has_code(tool, "VOL024"), "expected VOL024 for {desc}");
    }
}

#[test]
fn f21_vol024_still_accepts_whole_word_and_plural_return_cues() {
    for desc in [
        "Triggers a background sync and returns the job id.",
        "Triggers a background sync and exposes the job ids.",
        "Collects audit logs from the worker.",
        "Fetches matching rows from storage.",
        "Extracts canonical page urls.",
        "Exports signing keys from the vault.",
    ] {
        let tool = ToolSpec::new("sync_worker", Some(desc), schema(json!({"type": "object"})))
            .with_annotations(clean_hints());
        assert!(!has_code(tool, "VOL024"), "unexpected VOL024 for {desc}");
    }
}

#[test]
fn f11_chained_ref_sibling_keywords_and_array_index_refs() {
    let chained = ToolSpec::new(
        "query_records",
        Some("Queries records using a filter and returns JSON, capped at 50."),
        schema(json!({
            "type": "object",
            "$defs": {
                "Alias": { "$ref": "#/$defs/Real" },
                "Real": {
                    "type": "object",
                    "properties": {
                        "owner": { "type": "string" }
                    }
                },
                "StrAlias": { "$ref": "#/$defs/Str" },
                "Str": { "type": "string" }
            },
            "properties": {
                "filter": { "$ref": "#/$defs/Alias", "description": "Filter object." },
                "status": { "$ref": "#/$defs/StrAlias", "description": "Record status." }
            }
        })),
    )
    .with_annotations(clean_hints());
    let report = Auditor::default().audit(&Catalog::new([chained]));
    let vol009 = report
        .findings
        .iter()
        .find(|f| f.code == "VOL009")
        .expect("expected VOL009 on chained $ref nested property");
    assert_eq!(
        vol009.evidence["undocumented_parameters"],
        json!(["filter.owner"])
    );
    assert!(report.findings.iter().any(|f| f.code == "VOL010"));

    let sibling_bounds = ToolSpec::new(
        "get_page",
        Some("Fetches one page of results and returns JSON."),
        schema(json!({
            "type": "object",
            "$defs": { "Int": { "type": "integer" } },
            "properties": {
                "limit": {
                    "$ref": "#/$defs/Int",
                    "minimum": 50,
                    "maximum": 10,
                    "description": "Page size."
                }
            }
        })),
    )
    .with_annotations(clean_hints());
    assert!(has_code(sibling_bounds, "VOL021"));

    let sibling_props = ToolSpec::new(
        "get_filtered",
        Some("Fetches filtered items and returns JSON."),
        schema(json!({
            "type": "object",
            "$defs": {
                "Base": {
                    "type": "object",
                    "properties": {
                        "ok": { "type": "string", "description": "Base field." }
                    }
                }
            },
            "properties": {
                "filter": {
                    "$ref": "#/$defs/Base",
                    "description": "Filter object.",
                    "properties": {
                        "extra": { "type": "string" }
                    }
                }
            }
        })),
    )
    .with_annotations(clean_hints());
    let prop_report = Auditor::default().audit(&Catalog::new([sibling_props]));
    let prop_vol009 = prop_report
        .findings
        .iter()
        .find(|f| f.code == "VOL009")
        .expect("expected VOL009 on $ref sibling property");
    assert_eq!(
        prop_vol009.evidence["undocumented_parameters"],
        json!(["filter.extra"])
    );

    let sibling_enum = ToolSpec::new(
        "get_order",
        Some("Fetches an order by status and returns JSON."),
        schema(json!({
            "type": "object",
            "$defs": {
                "Str": { "type": "string", "description": "Order status." }
            },
            "properties": {
                "status": { "$ref": "#/$defs/Str", "enum": ["open", "closed"] }
            }
        })),
    )
    .with_annotations(clean_hints());
    assert!(!has_code(sibling_enum, "VOL010"));

    let array_index_ref = ToolSpec::new(
        "pick_choice",
        Some("Picks a choice entry and returns JSON."),
        schema(json!({
            "type": "object",
            "$defs": {
                "Choices": {
                    "oneOf": [
                        { "type": "string" },
                        { "type": "integer" }
                    ]
                }
            },
            "properties": {
                "choice": {
                    "$ref": "#/$defs/Choices/oneOf/0",
                    "description": "Selected choice."
                }
            }
        })),
    )
    .with_annotations(clean_hints());
    assert!(!has_code(array_index_ref, "VOL020"));
}

#[test]
fn f11_ref_guards_cycles_sibling_required_and_bad_array_indices() {
    let cyclic = ToolSpec::new(
        "walk_graph",
        Some("Walks a graph node and returns JSON."),
        schema(json!({
            "type": "object",
            "$defs": {
                "A": { "$ref": "#/$defs/B" },
                "B": { "$ref": "#/$defs/A" }
            },
            "properties": {
                "node": { "$ref": "#/$defs/A", "description": "Graph node." }
            }
        })),
    )
    .with_annotations(clean_hints());
    assert!(!has_code(cyclic, "VOL020"));

    let sibling_required = ToolSpec::new(
        "get_item",
        Some("Gets an item by filter and returns JSON."),
        schema(json!({
            "type": "object",
            "$defs": {
                "Base": {
                    "type": "object",
                    "properties": {
                        "id": { "type": "string", "description": "Item ID." }
                    }
                }
            },
            "properties": {
                "filter": {
                    "$ref": "#/$defs/Base",
                    "required": ["id"],
                    "description": "Filter."
                }
            }
        })),
    )
    .with_annotations(clean_hints());
    assert!(!has_code(sibling_required, "VOL021"));

    for bad_ref in ["#/$defs/Choices/oneOf/5", "#/$defs/Choices/oneOf/00"] {
        let broken = ToolSpec::new(
            "pick_choice",
            Some("Picks a choice entry and returns JSON."),
            schema(json!({
                "type": "object",
                "$defs": {
                    "Choices": {
                        "oneOf": [{ "type": "string" }]
                    }
                },
                "properties": {
                    "choice": { "$ref": bad_ref, "description": "Selected choice." }
                }
            })),
        )
        .with_annotations(clean_hints());
        assert!(has_code(broken, "VOL020"), "expected VOL020 for {bad_ref}");
    }
}
