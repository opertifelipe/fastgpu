use std::process::Command;
fn cli(dir: &std::path::Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_fastgpu"));
    command
        .env("GPU_CONFIG_DIR", dir.join("profile"))
        .env("HOME", dir)
        .env_remove("RUNPOD_API_KEY");
    command
}
#[test]
fn version_help_and_config_without_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let output = cli(dir.path()).arg("--version").output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "fastgpu version 0.6.0\n"
    );
    for args in [
        vec![],
        vec!["--help"],
        vec!["help", "deploy"],
        vec!["worker", "--help"],
        vec!["config"],
    ] {
        let output = cli(dir.path()).args(&args).output().unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert!(!dir.path().join("profile").exists());
}
#[test]
fn errors_use_fastgpu_prefix_and_worker_rejects_unknown_fields() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        vec!["unknown"],
        vec!["mkdir", "example"],
        vec!["pods"],
        vec!["balance"],
        vec!["up", "--medium", "--large"],
        vec!["worker", "prepare", "unknown"],
        vec!["worker", "deploy"],
    ] {
        let output = cli(dir.path()).args(&args).output().unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(String::from_utf8_lossy(&output.stderr).starts_with("fastgpu:"));
    }
}
#[test]
fn malformed_profile_is_reported_without_dumping_contents() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("profile")).unwrap();
    std::fs::write(dir.path().join("profile/config.json"), "{invalid}").unwrap();
    let output = cli(dir.path()).arg("config").output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("config.json"));
    let output = cli(dir.path()).output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("Usage:"));
}

#[test]
fn json_results_cover_global_flags_help_and_empty_state() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        vec!["--json", "config"],
        vec!["config", "--json"],
        vec!["--json", "--help"],
        vec!["--help", "--json"],
        vec!["clone", "--help", "--json"],
        vec!["--json", "--version"],
        vec!["--json"],
    ] {
        let output = cli(dir.path()).args(&args).output().unwrap();
        assert!(output.status.success(), "{args:?}: {:?}", output);
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|e| panic!("{args:?}: {e}: {:?}", output));
        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["ok"], true);
        assert_eq!(value["output_truncated"], false);
        assert!(value.get("data").is_some());
        assert!(value["output"].is_string());
        assert!(value.get("error").is_none());
        if args.contains(&"config") {
            assert_eq!(value["data"]["local_port"], 8080);
            assert_eq!(value["output"], "");
        }
    }
    assert!(!dir.path().join("profile/config.json").exists());
    assert!(!dir.path().join("profile/state.json").exists());
}

#[test]
fn json_errors_have_stable_categories_and_exit_codes() {
    let dir = tempfile::tempdir().unwrap();
    for (args, code, status) in [
        (vec!["--json", "unknown"], "INVALID_ARGUMENT", 2),
        (
            vec!["--json", "up", "--medium", "--large"],
            "INVALID_ARGUMENT",
            2,
        ),
        (
            vec!["--json", "--timeout", "0", "config"],
            "INVALID_ARGUMENT",
            2,
        ),
        (vec!["--json", "status"], "AUTHENTICATION", 4),
        (vec!["--json", "shell"], "INVALID_ARGUMENT", 2),
        (vec!["--json", "worker", "serve"], "INVALID_ARGUMENT", 2),
        (
            vec!["shell", "--json", "--tty", "--", "true"],
            "INVALID_ARGUMENT",
            2,
        ),
    ] {
        let output = cli(dir.path()).args(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(status), "{args:?}: {:?}", output);
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["ok"], false);
        assert_eq!(value["error"]["code"], code);
        assert_eq!(value["error"]["exit_code"], status);
        assert!(value["error"]["message"].is_string());
        assert!(output.stderr.is_empty());
    }
    std::fs::create_dir(dir.path().join("profile")).unwrap();
    std::fs::write(dir.path().join("profile/config.json"), "{invalid}").unwrap();
    let output = cli(dir.path()).args(["--json", "config"]).output().unwrap();
    assert_eq!(output.status.code(), Some(3));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["error"]["code"], "CONFIGURATION");
}

#[test]
fn remote_json_argument_does_not_enable_cli_json_mode() {
    let dir = tempfile::tempdir().unwrap();
    let output = cli(dir.path())
        .args(["shell", "--", "echo", "--json"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("fastgpu:"));
}

#[test]
fn available_presets_are_offline_and_do_not_create_a_profile() {
    let dir = tempfile::tempdir().unwrap();
    let out = cli(dir.path())
        .args(["deploy", "--available", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let names: Vec<_> = result["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["model"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["qwen3.8-27b", "qwen4-35b-a3b"]);
    assert!(!dir.path().join("profile").exists());
    for args in [
        ["deploy", "--available", "qwen3.8-27b"],
        ["volume", "resize", "100"],
    ] {
        assert_eq!(cli(dir.path()).args(args).status().unwrap().code(), Some(2));
    }
}

#[test]
fn runs_require_commands_and_unsupported_deployments_fail_offline() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        vec!["run"],
        vec!["run", "--tty", "--", "python"],
        vec!["deploy", "--engine", "ollama"],
        vec!["deploy", "--engine", "vllm"],
        vec!["deploy", "--reconnect", "qwen4-35b-a3b"],
        vec!["deploy", "--reconnect", "--context", "131072"],
        vec!["deploy", "--local-port", "0"],
    ] {
        let out = cli(dir.path()).arg("--json").args(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["error"]["code"], "INVALID_ARGUMENT");
    }
    let out = cli(dir.path())
        .args(["run", "--", "echo", "--json"])
        .output()
        .unwrap();
    assert!(out.stdout.is_empty());
    assert_eq!(out.status.code(), Some(4));
}
