use gdl_composer::{
    ComposerState, build_composer_argv, build_composer_argv_with_config, build_composer_config,
    config_defaults, parse_typed_config_value, redact_auth_config,
};
use serde_json::Value;

fn state(v: &Value) -> ComposerState {
    let mut s = ComposerState {
        use_active_config: true,
        cookies_browser: "none".into(),
        cookies_update: true,
        no_input: true,
        mode: "download".into(),
        archive_format: "none".into(),
        ..Default::default()
    };
    macro_rules! strfield {
        ($field:ident) => {
            if let Some(x) = v.get(stringify!($field)).and_then(Value::as_str) {
                s.$field = x.into();
            }
        };
    }
    macro_rules! boolfield {
        ($field:ident) => {
            if let Some(x) = v.get(stringify!($field)).and_then(Value::as_bool) {
                s.$field = x;
            }
        };
    }
    macro_rules! intfield {
        ($field:ident) => {
            if let Some(x) = v.get(stringify!($field)).and_then(Value::as_i64) {
                s.$field = x;
            }
        };
    }
    strfield!(destination);
    strfield!(filename);
    strfield!(auth_category);
    strfield!(username);
    strfield!(secret_key);
    strfield!(secret_value);
    strfield!(extra_auth_key);
    strfield!(extra_auth_value);
    strfield!(cookies_browser);
    strfield!(cookies_profile);
    strfield!(cookies_domain);
    strfield!(cookies_file);
    strfield!(archive_path);
    strfield!(sleep_request);
    strfield!(sleep_429);
    strfield!(file_range);
    strfield!(date_after);
    strfield!(date_before);
    strfield!(filter_expr);
    strfield!(proxy);
    strfield!(user_agent);
    strfield!(mode);
    strfield!(archive_format);
    strfield!(extra_args);
    boolfield!(apply_to_config);
    boolfield!(use_active_config);
    boolfield!(exact_destination);
    boolfield!(cookies_update);
    boolfield!(archive_enabled);
    boolfield!(metadata_json);
    boolfield!(info_json);
    boolfield!(windows_filenames);
    boolfield!(no_input);
    intfield!(retries);
    intfield!(timeout);
    s.directory = v
        .get("directory")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    s
}

#[test]
fn generated_composer_cases_match_rust() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/composer_cases.json"))
        .expect("valid generated fixture");
    for case in fixture["argv"].as_array().expect("argv cases") {
        let actual: Vec<Value> =
            build_composer_argv(&state(&case["state"]), case["url"].as_str().unwrap_or(""))
                .into_iter()
                .map(Value::String)
                .collect();
        assert_eq!(
            Value::Array(actual),
            case["result"],
            "argv state: {}",
            case["state"]
        );
    }
    for case in fixture["argv_config_path"]
        .as_array()
        .expect("config-path argv cases")
    {
        let actual: Vec<Value> = build_composer_argv_with_config(
            &state(&case["state"]),
            case["url"].as_str().unwrap_or(""),
            case["config_path"].as_str(),
        )
        .into_iter()
        .map(Value::String)
        .collect();
        assert_eq!(
            Value::Array(actual),
            case["result"],
            "config-path argv case: {case}"
        );
    }
    for case in fixture["config"].as_array().expect("config cases") {
        let actual = build_composer_config(
            &state(&case["state"]),
            case.get("site_blocks"),
            case.get("existing"),
        );
        assert_eq!(actual, case["result"], "config state: {}", case["state"]);
    }
    for case in fixture["config_defaults"]
        .as_array()
        .expect("defaults cases")
    {
        let values = case.as_array().expect("defaults tuple");
        assert_eq!(config_defaults(&values[0]), values[1]);
    }
    for case in fixture["typed_values"].as_array().expect("typed cases") {
        let values = case.as_array().expect("typed tuple");
        assert_eq!(
            parse_typed_config_value(
                values[0].as_str().unwrap_or(""),
                values[1].as_str().unwrap_or("")
            ),
            Ok(values[2].clone())
        );
    }
    for case in fixture["redacted"].as_array().expect("redaction cases") {
        let values = case.as_array().expect("redaction tuple");
        assert_eq!(redact_auth_config(&values[0], &[]), values[1]);
    }
}
