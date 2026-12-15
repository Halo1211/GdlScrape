//! Resolve postprocessor settings without initializing or executing actions.
//!
//! Port of `gallery_dl_app/postprocessor_config.py`.

use serde_json::{Map, Value};

/// Root overrides win; otherwise the nearest extractor scope wins.
///
/// An explicit null or empty object stops inheritance, matching gallery-dl.
/// Scopes are ordered from shared extractor settings to the current page.
pub fn postprocessor_options(
    config: &Map<String, Value>,
    scopes: &[Map<String, Value>],
) -> Map<String, Value> {
    for block in std::iter::once(config).chain(scopes.iter().rev()) {
        if let Some(value) = block.get("postprocessor-options") {
            return match value {
                Value::Object(options) => options.clone(),
                _ => Map::new(),
            };
        }
    }
    Map::new()
}

/// Match preset, override and name/mode/event precedence in `DownloadJob`.
///
/// `action` is either a named preset (JSON string) or an inline action (JSON
/// object). Any other JSON value resolves to an empty action, mirroring the
/// Python helper.
pub fn resolved_postprocessor_action(
    config: &Map<String, Value>,
    action: &Value,
    overrides: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let presets = config.get("postprocessor").and_then(Value::as_object);

    let mut result = match action {
        Value::String(name) => match presets.and_then(|presets| presets.get(name)) {
            Some(Value::Object(preset)) if !preset.is_empty() => preset.clone(),
            _ => {
                let mut result = Map::new();
                result.insert("name".to_string(), Value::String(name.clone()));
                result
            }
        },
        Value::Object(object) => {
            let mut result = object.clone();
            if let Some(Value::String(kind)) = result.get("type") {
                let kind = kind.clone();
                if let Some(Value::Object(preset)) = presets.and_then(|presets| presets.get(&kind))
                {
                    let mut merged = preset.clone();
                    merged.extend(result);
                    result = merged;
                }
                result.entry("name").or_insert_with(|| Value::String(kind));
            }
            result
        }
        _ => return Map::new(),
    };

    if let Some(overrides) = overrides
        && !overrides.is_empty()
    {
        for (key, value) in overrides {
            result.insert(key.clone(), value.clone());
        }
    }

    let mut name = match result.get("name") {
        Some(Value::String(name)) => name.clone(),
        _ => return result,
    };
    if let Some((before, event)) = name.rsplit_once('@') {
        result.insert("name".to_string(), Value::String(before.to_string()));
        result
            .entry("event")
            .or_insert_with(|| Value::String(event.to_string()));
        name = before.to_string();
    }
    if let Some((before, mode)) = name.rsplit_once('/') {
        result.insert("name".to_string(), Value::String(before.to_string()));
        result
            .entry("mode")
            .or_insert_with(|| Value::String(mode.to_string()));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object(value: &Value) -> &Map<String, Value> {
        value.as_object().expect("expected a JSON object")
    }

    fn online_config() -> Value {
        serde_json::from_str(include_str!(
            "../../../old/tests/fixtures/configs/online-patterns.json"
        ))
        .expect("fixture must be valid JSON")
    }

    #[test]
    fn options_prefer_root_then_nearest_scope() {
        let config = json!({});
        let shared = json!({"postprocessor-options": {"indent": 2}});
        let page = json!({"postprocessor-options": {"indent": 4}});
        let scopes = [object(&shared).clone(), object(&page).clone()];
        assert_eq!(
            postprocessor_options(object(&config), &scopes),
            object(&json!({"indent": 4})).clone()
        );
        let root = json!({"postprocessor-options": {"indent": 8}});
        assert_eq!(
            postprocessor_options(object(&root), &scopes),
            object(&json!({"indent": 8})).clone()
        );
    }

    #[test]
    fn options_stop_inheritance_on_null_empty_or_non_object() {
        let shared = json!({"postprocessor-options": {"indent": 2}});
        for stop in [json!(null), json!({}), json!("invalid")] {
            let page = json!({"postprocessor-options": stop});
            let scopes = [object(&shared).clone(), object(&page).clone()];
            assert_eq!(postprocessor_options(&Map::new(), &scopes), Map::new());
        }
    }

    #[test]
    fn options_default_to_empty_and_return_deep_copies() {
        assert_eq!(postprocessor_options(&Map::new(), &[]), Map::new());
        let config = json!({"postprocessor-options": {"indent": 2, "nested": {"a": [1]}}});
        let mut resolved = postprocessor_options(object(&config), &[]);
        resolved.insert("indent".to_string(), json!(9));
        if let Some(Value::Object(nested)) = resolved.get_mut("nested") {
            nested.insert("a".to_string(), json!([]));
        }
        assert_eq!(
            config,
            json!({"postprocessor-options": {"indent": 2, "nested": {"a": [1]}}})
        );
    }

    #[test]
    fn named_preset_resolves_name_mode_and_event() {
        let config = online_config();
        let resolved = resolved_postprocessor_action(object(&config), &json!("ugoira-copy"), None);
        assert_eq!(resolved.get("name"), Some(&json!("ugoira")));
        assert_eq!(resolved.get("extension"), Some(&json!("mkv")));

        let resolved = resolved_postprocessor_action(object(&config), &json!("meta"), None);
        assert_eq!(resolved.get("name"), Some(&json!("metadata")));
        assert_eq!(resolved.get("mode"), Some(&json!("json")));
        assert_eq!(resolved.get("event"), Some(&json!("post")));
        assert_eq!(resolved.get("indent"), Some(&json!(2)));
    }

    #[test]
    fn unnamed_action_falls_back_to_its_own_name() {
        let config = json!({"postprocessor": {"empty": {}, "nameless": {"extension": "cbz"}}});
        assert_eq!(
            resolved_postprocessor_action(object(&config), &json!("missing"), None),
            object(&json!({"name": "missing"})).clone()
        );
        assert_eq!(
            resolved_postprocessor_action(object(&config), &json!("empty"), None),
            object(&json!({"name": "empty"})).clone()
        );
        // A non-empty preset without "name" is returned as-is, like the Python helper.
        assert_eq!(
            resolved_postprocessor_action(object(&config), &json!("nameless"), None),
            object(&json!({"extension": "cbz"})).clone()
        );
    }

    #[test]
    fn inline_action_merges_preset_and_inline_values_win() {
        let config = online_config();
        let action = json!({"type": "meta", "filename": "{id}.json"});
        let resolved = resolved_postprocessor_action(object(&config), &action, None);
        assert_eq!(resolved.get("name"), Some(&json!("metadata")));
        assert_eq!(resolved.get("mode"), Some(&json!("json")));
        assert_eq!(resolved.get("event"), Some(&json!("post")));
        assert_eq!(resolved.get("indent"), Some(&json!(2)));
        assert_eq!(resolved.get("filename"), Some(&json!("{id}.json")));
    }

    #[test]
    fn inline_action_defaults_name_to_type_when_no_preset_matches() {
        let config = json!({});
        let resolved = resolved_postprocessor_action(
            object(&config),
            &json!({"type": "metadata/json@post", "indent": 4}),
            None,
        );
        assert_eq!(resolved.get("name"), Some(&json!("metadata")));
        assert_eq!(resolved.get("mode"), Some(&json!("json")));
        assert_eq!(resolved.get("event"), Some(&json!("post")));
        assert_eq!(resolved.get("indent"), Some(&json!(4)));

        // A non-string type is kept as-is and does not default a name.
        let resolved = resolved_postprocessor_action(object(&config), &json!({"type": 5}), None);
        assert_eq!(resolved, object(&json!({"type": 5})).clone());
    }

    #[test]
    fn explicit_name_and_existing_event_or_mode_are_not_overwritten() {
        let config = json!({"postprocessor": {"preset": {"name": "zip", "event": "file", "mode": "archive"}}});
        let resolved = resolved_postprocessor_action(
            object(&config),
            &json!({"type": "preset", "name": "metadata/json@after"}),
            None,
        );
        assert_eq!(resolved.get("name"), Some(&json!("metadata")));
        assert_eq!(resolved.get("event"), Some(&json!("file")));
        assert_eq!(resolved.get("mode"), Some(&json!("archive")));
    }

    #[test]
    fn overrides_are_applied_last_and_deep_copied() {
        let config = json!({});
        let overrides = json!({"indent": 8, "filter": "True"});
        let resolved = resolved_postprocessor_action(
            object(&config),
            &json!("content"),
            Some(object(&overrides)),
        );
        assert_eq!(resolved.get("indent"), Some(&json!(8)));
        assert_eq!(resolved.get("filter"), Some(&json!("True")));

        let empty = json!({});
        let resolved =
            resolved_postprocessor_action(object(&config), &json!("content"), Some(object(&empty)));
        assert_eq!(resolved, object(&json!({"name": "content"})).clone());
    }

    #[test]
    fn unsupported_actions_resolve_to_empty() {
        let config = online_config();
        for action in [json!(null), json!(5), json!([1, 2]), json!(true)] {
            assert_eq!(
                resolved_postprocessor_action(object(&config), &action, None),
                Map::new()
            );
        }
    }

    #[test]
    fn non_string_names_are_returned_without_splitting() {
        let config = json!({"postprocessor": {"odd": {"name": 5, "mode": "json"}}});
        let resolved = resolved_postprocessor_action(object(&config), &json!("odd"), None);
        assert_eq!(resolved.get("name"), Some(&json!(5)));
        assert_eq!(resolved.get("mode"), Some(&json!("json")));
    }

    #[test]
    fn empty_name_before_event_is_split() {
        let config = json!({});
        let resolved = resolved_postprocessor_action(object(&config), &json!("@post"), None);
        assert_eq!(resolved.get("name"), Some(&json!("")));
        assert_eq!(resolved.get("event"), Some(&json!("post")));
    }

    #[test]
    fn action_and_config_are_not_mutated() {
        let config =
            json!({"postprocessor": {"meta": {"name": "metadata/json@post", "indent": 2}}});
        let action = json!({"type": "meta", "filename": "{id}.json"});
        let overrides = json!({"indent": 8});
        let before = (config.clone(), action.clone(), overrides.clone());
        let mut resolved =
            resolved_postprocessor_action(object(&config), &action, Some(object(&overrides)));
        resolved.insert("indent".to_string(), json!(1));
        assert_eq!((config, action, overrides), before);
    }
}
