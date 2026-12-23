//! Command construction ported from `DownloadWorker.build_command` and
//! `DownloadWorker.command_allows_postprocessing` in `workers.py`.
//!
//! Defaults are inserted only when the explicit arguments (base command
//! extras before `--`, GUI extra args, then the job row -- in that exact
//! order) do not already provide the option, and the final argv splices
//! defaults + extra args before the base command's `--` boundary. All
//! values stay separate argv entries; no shell is involved.

use std::collections::BTreeMap;

use gdl_core::{
    DownloadJob, ServicePolicy, command_string_to_argv, ensure_no_option, is_gallery_dl_invocation,
    normalize_destination_argv, safe_expand_path, split_command, strip_gallery_dl_invocation,
};

/// Inspected `build_command` failure message for an empty base command
/// (Python raises `FileNotFoundError("gallery-dl command is empty")`,
/// which `run()` reports through its not-found branch).
pub const EMPTY_COMMAND_ERROR: &str = "gallery-dl command is empty";

/// Service key used for policy lookups: Python
/// `str(job.service or "-").lower()`.
pub fn service_key(job: &DownloadJob) -> String {
    if job.service.is_empty() {
        "-".to_owned()
    } else {
        job.service.to_lowercase()
    }
}

/// Policy lookup shared by command building and delays.
pub fn policy_for<'a>(
    policy: &'a BTreeMap<String, ServicePolicy>,
    job: &DownloadJob,
) -> Option<&'a ServicePolicy> {
    policy.get(&service_key(job))
}

/// Build argv from a base command string and worker settings, using the
/// same precedence as the Python worker. `service_policy` should already
/// be sanitized (the worker sanitizes at construction).
#[allow(clippy::too_many_arguments)]
pub fn build_command(
    command: &str,
    config_path: Option<&str>,
    output_dir: &str,
    cookies_browser: &str,
    retries: i64,
    extra_args: &str,
    job: &DownloadJob,
    service_policy: &BTreeMap<String, ServicePolicy>,
) -> Result<Vec<String>, String> {
    let base = command_string_to_argv(Some(command));
    if base.is_empty() {
        return Err(EMPTY_COMMAND_ERROR.to_owned());
    }

    let row = normalize_destination_argv(&split_command(&job.raw));
    let args = if job.is_command {
        strip_gallery_dl_invocation(&row)
    } else {
        // A hand-written row may be `URL --range 1-10`; a single raw URL
        // stays one argv element.
        if row.len() > 1 {
            row
        } else {
            vec![job.raw.clone()]
        }
    };

    let extra = normalize_destination_argv(&split_command(extra_args.trim()));
    // Only gallery-dl's own arguments count as explicit overrides; Python
    // launchers and arbitrary wrapper commands have their own flags.
    let base_args = if is_gallery_dl_invocation(&base) {
        strip_gallery_dl_invocation(&base)
    } else {
        Vec::new()
    };
    let boundary = base_args.iter().position(|arg| arg == "--");
    let mut explicit = Vec::new();
    if let Some(at) = boundary {
        explicit.extend_from_slice(&base_args[..at]);
        explicit.extend(extra.iter().cloned());
        explicit.extend_from_slice(&base_args[at..]);
    } else {
        explicit.extend(base_args.iter().cloned());
        explicit.extend(extra.iter().cloned());
    }
    explicit.extend(args.iter().cloned());

    let mut defaults: Vec<String> = Vec::new();
    if let Some(raw_config) = config_path.filter(|value| !value.is_empty()) {
        let config = safe_expand_path(raw_config);
        if config.is_file()
            && ensure_no_option(
                &explicit,
                &["-c", "--config", "--config-ignore", "--ignore-config"],
            )
        {
            defaults.push("--config".to_owned());
            defaults.push(config.to_string_lossy().into_owned());
        }
    }
    if !output_dir.trim().is_empty()
        && job.dest == "-"
        && ensure_no_option(&explicit, &["-d", "--destination", "-D", "--directory"])
    {
        defaults.push("-d".to_owned());
        defaults.push(output_dir.trim().to_owned());
    }
    if !cookies_browser.trim().is_empty()
        && cookies_browser.trim().to_lowercase() != "none"
        && ensure_no_option(&explicit, &["--cookies-from-browser", "-C", "--cookies"])
    {
        defaults.push("--cookies-from-browser".to_owned());
        defaults.push(cookies_browser.trim().to_lowercase());
    }
    // gallery-dl accepts both -R and --retries; recognize the short form so
    // a user-supplied "-R 5" is not duplicated by the GUI default.
    let policy_retries = policy_for(service_policy, job)
        .and_then(|policy| policy.get("retries"))
        .copied()
        .unwrap_or(retries);
    if policy_retries > 0 && ensure_no_option(&explicit, &["-R", "--retries"]) {
        defaults.push("--retries".to_owned());
        defaults.push(policy_retries.to_string());
    }

    let mut final_argv = base;
    if let Some(at) = boundary {
        let insertion = final_argv.len().saturating_sub(base_args.len()) + at;
        let splice: Vec<String> = defaults.into_iter().chain(extra).collect();
        final_argv.splice(insertion..insertion, splice);
    } else {
        final_argv.extend(defaults);
        final_argv.extend(extra);
    }
    final_argv.extend(args);
    Ok(final_argv)
}

/// Whether GUI transformations may touch the output of this command:
/// inspection-only gallery-dl arguments (simulate, get-urls, dump-json,
/// version, cache/config administration, ...) disable post-processing.
pub fn command_allows_postprocessing(cmd: &[String]) -> bool {
    let args = strip_gallery_dl_invocation(cmd);
    ensure_no_option(
        &args,
        &[
            "-s",
            "--simulate",
            "--no-download",
            "-g",
            "--get-urls",
            "-G",
            "--resolve-urls",
            "-j",
            "--dump-json",
            "-J",
            "--resolve-json",
            "-K",
            "--list-keywords",
            "-E",
            "--extractor-info",
            "--list-modules",
            "--list-extractors",
            "--version",
            "-h",
            "--help",
            "--config-create",
            "--config-status",
            "--config-open",
            "--cache-status",
            "--cache-show",
            "--cache-clear",
            "--clear-cache",
            "--cache-vacuum",
            "-U",
            "--update-check",
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use gdl_core::parse_line;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    fn job(raw: &str) -> DownloadJob {
        parse_line(raw, "", "").expect("parseable job row")
    }

    fn policy(entries: &[(&str, &[(&str, i64)])]) -> BTreeMap<String, ServicePolicy> {
        entries
            .iter()
            .map(|(service, pairs)| {
                (
                    (*service).to_owned(),
                    pairs
                        .iter()
                        .map(|(key, value)| ((*key).to_owned(), *value))
                        .collect::<ServicePolicy>(),
                )
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        command: &str,
        config: Option<&str>,
        output: &str,
        cookies: &str,
        retries: i64,
        extra: &str,
        job: &DownloadJob,
        service_policy: &BTreeMap<String, ServicePolicy>,
    ) -> Vec<String> {
        super::build_command(
            command,
            config,
            output,
            cookies,
            retries,
            extra,
            job,
            service_policy,
        )
        .expect("build command")
    }

    fn no_policy() -> BTreeMap<String, ServicePolicy> {
        BTreeMap::new()
    }

    #[test]
    fn rejects_empty_executable() {
        assert_eq!(
            super::build_command(
                "",
                None,
                "",
                "",
                0,
                "",
                &job("https://example.com/a"),
                &no_policy()
            ),
            Err(EMPTY_COMMAND_ERROR.to_owned())
        );
    }

    #[test]
    fn shorthand_row_tokenizes_and_defaults_retry() {
        let parsed = job("https://example.com/a --range 1-10 -d \"D:/Other Folder\"");
        let argv = build("gallery-dl", None, "", "none", 3, "", &parsed, &no_policy());
        assert_eq!(
            argv,
            [
                "gallery-dl",
                "--retries",
                "3",
                "https://example.com/a",
                "--range",
                "1-10",
                "-d",
                "D:/Other Folder",
            ]
        );
    }

    #[test]
    fn gui_defaults_do_not_duplicate_explicit_options() {
        let parsed = job("gallery-dl -c \"D:/custom.json\" -d \"D:/custom\" -R 9 \
             --cookies-from-browser edge https://example.com/a");
        let argv = build(
            "gallery-dl",
            Some("D:/ignored.json"),
            "D:/Downloads",
            "firefox",
            3,
            "",
            &parsed,
            &no_policy(),
        );
        assert_eq!(argv.iter().filter(|arg| *arg == "-c").count(), 1);
        assert_eq!(argv.iter().filter(|arg| *arg == "-d").count(), 1);
        assert_eq!(argv.iter().filter(|arg| *arg == "-R").count(), 1);
        assert_eq!(
            argv.iter()
                .filter(|arg| *arg == "--cookies-from-browser")
                .count(),
            1
        );
        assert!(!argv.iter().any(|arg| arg == "--retries"));
        assert!(!argv.iter().any(|arg| arg == "--config"));
    }

    #[test]
    fn attached_short_options_override_gui_defaults() {
        let dir = std::env::temp_dir().join(format!("gdl-worker-cmd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let gui_config = dir.join("gui.json");
        std::fs::write(&gui_config, "{}").expect("write config");
        let parsed = job("gallery-dl -cD:/custom.json -R5 -Ccookies.txt https://example.com/a");
        let argv = build(
            "gallery-dl",
            gui_config.to_str(),
            "",
            "firefox",
            9,
            "",
            &parsed,
            &no_policy(),
        );
        let _ = std::fs::remove_dir_all(dir);
        assert!(!argv.iter().any(|arg| arg == "--config"));
        assert!(!argv.iter().any(|arg| arg == "--cookies-from-browser"));
        assert!(!argv.iter().any(|arg| arg == "--retries"));
    }

    #[test]
    fn both_config_ignore_aliases_block_gui_config() {
        let dir = std::env::temp_dir().join(format!("gdl-worker-cmd2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let config = dir.join("private-config.json");
        std::fs::write(&config, "{}").expect("write config");
        for flag in ["--config-ignore", "--ignore-config"] {
            let parsed = job(&format!("gallery-dl {flag} https://example.com/item"));
            let argv = build(
                "gallery-dl",
                config.to_str(),
                "",
                "none",
                0,
                "",
                &parsed,
                &no_policy(),
            );
            assert!(
                !argv.iter().any(|arg| arg == "--config"),
                "{flag}: {argv:?}"
            );
            let config_text = config.to_string_lossy();
            assert!(
                !argv.iter().any(|arg| arg.as_str() == config_text.as_ref()),
                "{flag}: {argv:?}"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn config_directory_is_not_passed_as_config_file() {
        let dir = std::env::temp_dir().join(format!("gdl-worker-cmd3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let argv = build(
            "gallery-dl",
            dir.to_str(),
            "",
            "none",
            0,
            "",
            &job("https://example.com/a"),
            &no_policy(),
        );
        let _ = std::fs::remove_dir_all(dir);
        assert!(!argv.iter().any(|arg| arg == "--config"));
    }

    #[test]
    fn exact_destination_is_not_overridden_by_gui_default() {
        let parsed = job("gallery-dl -D \"D:/Exact Folder\" https://example.com/a");
        let argv = build(
            "gallery-dl",
            None,
            "D:/GUI Default",
            "none",
            0,
            "",
            &parsed,
            &no_policy(),
        );
        assert!(argv.iter().any(|arg| arg == "-D"));
        assert!(!argv.iter().any(|arg| arg == "-d"));
        assert!(!argv.iter().any(|arg| arg == "D:/GUI Default"));
    }

    #[test]
    fn extra_args_before_base_boundary_override_defaults() {
        let argv = build(
            "gallery-dl --",
            None,
            "fallback",
            "chrome",
            3,
            "--config-ignore -C cookies.txt -R 0 -d \"D:/Creator  Name\"",
            &job("https://example.com/a"),
            &no_policy(),
        );
        assert!(!argv.iter().any(|arg| arg == "--config"), "{argv:?}");
        assert!(
            !argv.iter().any(|arg| arg == "--cookies-from-browser"),
            "{argv:?}"
        );
        assert!(!argv.iter().any(|arg| arg == "--retries"), "{argv:?}");
        assert!(!argv.iter().any(|arg| arg == "fallback"), "{argv:?}");
        assert!(argv.iter().any(|arg| arg == "D:/Creator  Name"), "{argv:?}");
        // The base `--` boundary stays after the inserted options.
        let boundary = argv.iter().position(|arg| arg == "--").expect("boundary");
        assert!(boundary > argv.iter().position(|arg| arg == "-R").expect("extra -R"));
    }

    #[test]
    fn base_retry_and_cookie_settings_are_not_overridden() {
        let argv = build(
            "gallery-dl --retries 7",
            None,
            "",
            "none",
            2,
            "",
            &job("https://example.com/a"),
            &no_policy(),
        );
        assert!(!argv.iter().any(|arg| arg == "--retries"
            && argv[argv.iter().position(|a| a == arg).expect("pos") + 1] == "2"));
        let position = argv
            .iter()
            .position(|arg| arg == "--retries")
            .expect("retries");
        assert_eq!(argv[position + 1], "7");

        let argv = build(
            "gallery-dl --cookies-from-browser firefox",
            None,
            "",
            "chrome",
            0,
            "",
            &job("https://example.com/a"),
            &no_policy(),
        );
        assert_eq!(
            argv.iter()
                .filter(|arg| *arg == "--cookies-from-browser")
                .count(),
            1
        );
    }

    #[test]
    fn combined_cookie_and_retry_options_block_defaults() {
        let parsed = job("gallery-dl -qR7 -vC fixture-cookies.txt https://example.com/a");
        let argv = build(
            "gallery-dl",
            None,
            "",
            "chrome",
            2,
            "",
            &parsed,
            &no_policy(),
        );
        assert!(!argv.iter().any(|arg| arg == "--retries"));
        assert!(!argv.iter().any(|arg| arg == "--cookies-from-browser"));
    }

    #[test]
    fn policy_retries_zero_suppresses_default_and_missing_service_uses_default() {
        let mut parsed = job("https://example.com/a");
        parsed.service = "example".to_owned();
        let zero = policy(&[("example", &[("retries", 0), ("delay", 0)])]);
        let argv = build("gallery-dl", None, "", "none", 3, "", &parsed, &zero);
        assert!(!argv.iter().any(|arg| arg == "--retries"), "{argv:?}");

        let five = policy(&[("example", &[("retries", 5)])]);
        let argv = build("gallery-dl", None, "", "none", 3, "", &parsed, &five);
        let position = argv
            .iter()
            .position(|arg| arg == "--retries")
            .expect("retries");
        assert_eq!(argv[position + 1], "5");

        let other = job("https://other.example/a");
        let argv = build("gallery-dl", None, "", "none", 3, "", &other, &five);
        let position = argv
            .iter()
            .position(|arg| arg == "--retries")
            .expect("retries");
        assert_eq!(argv[position + 1], "3");
    }

    #[test]
    fn cookies_none_and_empty_are_skipped() {
        for cookies in ["none", "None", " NONE ", ""] {
            let argv = build(
                "gallery-dl",
                None,
                "",
                cookies,
                0,
                "",
                &job("https://example.com/a"),
                &no_policy(),
            );
            assert!(
                !argv.iter().any(|arg| arg == "--cookies-from-browser"),
                "{cookies:?}: {argv:?}"
            );
        }
    }

    #[test]
    fn internal_engine_prefix_is_preserved_once() {
        // Port of test_internal_engine round-trip: the bundled-app prefix
        // `[exe, --gallery-dl]` survives, the engine flag is not duplicated,
        // and a user `-R7` blocks the GUI retry default.
        let exe = PathBuf::from("D:/Portable App/GdlScrape.exe")
            .to_string_lossy()
            .into_owned();
        let prefix = format!("\"{exe}\" --gallery-dl");
        let parsed = job(&format!("{prefix} --simulate -R7 https://example.com/item"));
        let argv = build(&prefix, None, "", "none", 2, "", &parsed, &no_policy());
        assert_eq!(&argv[..2], &[exe.as_str(), "--gallery-dl"]);
        assert_eq!(argv.iter().filter(|arg| *arg == "--gallery-dl").count(), 1);
        assert!(!argv.iter().any(|arg| arg == "--retries"));
        assert!(!command_allows_postprocessing(&argv));
    }

    #[test]
    fn python_module_base_retry_is_not_overridden() {
        let argv = build(
            "python -m gallery_dl -R7",
            None,
            "",
            "none",
            2,
            "",
            &job("https://example.com/a"),
            &no_policy(),
        );
        assert!(!argv.iter().any(|arg| arg == "--retries"), "{argv:?}");
        assert!(argv.iter().any(|arg| arg == "-R7"), "{argv:?}");
    }

    #[test]
    fn destination_like_option_values_are_not_defaults() {
        // `--exec -d` : the token after --exec is an option value, so the
        // GUI destination default still applies exactly once.
        let parsed = job("gallery-dl --exec \"-d\" https://example.com/a");
        let argv = build(
            "gallery-dl",
            None,
            "D:/GUI Default",
            "none",
            0,
            "",
            &parsed,
            &no_policy(),
        );
        assert_eq!(
            argv.iter().filter(|arg| *arg == "D:/GUI Default").count(),
            1
        );
    }

    #[test]
    #[ignore = "mutates process environment; run with --ignored --test-threads=1"]
    fn home_relative_and_env_var_config_files_are_expanded() {
        // Ports of test_worker_uses_home_relative_config_file (test_core)
        // and test_worker_config_environment_path_is_loaded
        // (test_audit_round4): build_command expands ~/ and $VAR/%VAR%
        // before the is_file check and passes the expanded path.
        let dir = std::env::temp_dir().join(format!("gdl-worker-cfgenv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let config_dir = dir.join("gallery-dl");
        std::fs::create_dir_all(&config_dir).expect("mkdir");
        let config = config_dir.join("config.json");
        std::fs::write(&config, "{}").expect("write config");

        let saved_home = std::env::var_os("HOME");
        let saved_profile = std::env::var_os("USERPROFILE");
        let saved_root = std::env::var_os("GDL_WORKER_TEST_ROOT");
        // SAFETY: this test is #[ignore]d; when run explicitly with
        // --test-threads=1 no other thread can read the environment, and the
        // saved values are restored before the test ends.
        unsafe {
            std::env::set_var("HOME", &dir);
            std::env::set_var("USERPROFILE", &dir);
            std::env::set_var("GDL_WORKER_TEST_ROOT", &dir);
        }
        let argv = build(
            "gallery-dl",
            Some("~/gallery-dl/config.json"),
            "",
            "none",
            0,
            "",
            &job("https://example.com/a"),
            &no_policy(),
        );
        let env_form = if cfg!(windows) {
            "%GDL_WORKER_TEST_ROOT%/gallery-dl/config.json"
        } else {
            "$GDL_WORKER_TEST_ROOT/gallery-dl/config.json"
        };
        let argv_env = build(
            "gallery-dl",
            Some(env_form),
            "",
            "none",
            0,
            "",
            &job("https://example.com/a"),
            &no_policy(),
        );
        // SAFETY: see above; restore the previous environment.
        unsafe {
            match saved_home {
                Some(value) => std::env::set_var("HOME", value),
                None => std::env::remove_var("HOME"),
            }
            match saved_profile {
                Some(value) => std::env::set_var("USERPROFILE", value),
                None => std::env::remove_var("USERPROFILE"),
            }
            match saved_root {
                Some(value) => std::env::set_var("GDL_WORKER_TEST_ROOT", value),
                None => std::env::remove_var("GDL_WORKER_TEST_ROOT"),
            }
        }
        for built in [&argv, &argv_env] {
            let position = built
                .iter()
                .position(|arg| arg == "--config")
                .expect("config arg");
            // Separator style differs (`~/rest` keeps `/` after the join);
            // compare with normalized separators.
            assert_eq!(
                built[position + 1].replace('\\', "/"),
                config.to_string_lossy().replace('\\', "/"),
                "{built:?}"
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn inspection_arguments_disable_postprocessing() {
        for flag in [
            "--simulate",
            "-s",
            "-vs",
            "--no-download",
            "--get-urls",
            "-g",
            "--dump-json",
            "-j",
            "--resolve-urls",
            "-G",
            "--resolve-json",
            "-J",
            "--list-keywords",
            "-K",
            "--extractor-info",
            "-E",
            "--list-modules",
            "--list-extractors",
            "--version",
            "-h",
            "--help",
            "--config-create",
            "--config-status",
            "--config-open",
            "--cache-status",
            "--cache-show",
            "--cache-clear",
            "--clear-cache",
            "--cache-vacuum",
            "-U",
            "--update-check",
        ] {
            let argv = vec![
                "gallery-dl".to_owned(),
                flag.to_owned(),
                "https://example.com/a".to_owned(),
            ];
            assert!(!command_allows_postprocessing(&argv), "{flag}");
        }
        // Simulation text inside values or after `--` is not a mode.
        for raw in [
            "gallery-dl -f --simulate https://example.com/item",
            "gallery-dl --filename=--simulate https://example.com/item",
            "gallery-dl -- https://example.com/item --simulate",
        ] {
            let parsed = job(raw);
            let argv = build("gallery-dl", None, "", "none", 0, "", &parsed, &no_policy());
            assert!(command_allows_postprocessing(&argv), "{raw}: {argv:?}");
        }
        assert!(command_allows_postprocessing(&[
            "gallery-dl".to_owned(),
            "https://example.com/a".to_owned()
        ]));
    }
}
