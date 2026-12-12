use crate::{
    api::*,
    cli::{Cli, Commands},
    config::*,
    engines::*,
    lifecycle::capacity_rejected,
    models::*,
    process,
    ssh::*,
    worker::*,
};
use anyhow::Result;
use clap::{CommandFactory, Parser};
use reqwest::{Client, Method};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

struct Request {
    method: String,
    path: String,
    headers: String,
    body: Value,
}
struct Response {
    status: u16,
    headers: String,
    body: Vec<u8>,
}
fn response(status: u16, value: Value) -> Response {
    Response {
        status,
        headers: String::new(),
        body: serde_json::to_vec(&value).unwrap(),
    }
}
fn ok(value: Value) -> Response {
    response(200, value)
}
struct Server {
    url: String,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}
async fn server(handler: impl FnMut(Request) -> Response + Send + 'static) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handler = Arc::new(Mutex::new(handler));
    let task = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let handler = handler.clone();
            tokio::spawn(async move {
                let mut data = Vec::new();
                let mut buf = [0; 4096];
                let end = loop {
                    let n = stream.read(&mut buf).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    data.extend_from_slice(&buf[..n]);
                    if let Some(n) = data.windows(4).position(|b| b == b"\r\n\r\n") {
                        break n + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&data[..end]).into_owned();
                let length = headers
                    .lines()
                    .filter_map(|l| l.split_once(':'))
                    .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                    .map(|(_, v)| v.trim().parse::<usize>().unwrap())
                    .unwrap_or(0);
                while data.len() < end + length {
                    let n = stream.read(&mut buf).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    data.extend_from_slice(&buf[..n]);
                }
                let mut words = headers.split_whitespace();
                let request = Request {
                    method: words.next().unwrap().into(),
                    path: words.next().unwrap().into(),
                    headers,
                    body: serde_json::from_slice(&data[end..]).unwrap_or(Value::Null),
                };
                let response = handler.lock().unwrap()(request);
                let head = format!(
                    "HTTP/1.1 {} Test\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n",
                    response.status,
                    response.body.len(),
                    response.headers
                );
                stream.write_all(head.as_bytes()).await.unwrap();
                stream.write_all(&response.body).await.unwrap();
            });
        }
    });
    Server { url, task }
}
fn api(server: &Server) -> Api {
    Api {
        base: server.url.clone(),
        key: "test-secret".into(),
        http: Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap(),
    }
}
fn app(dir: &Path, server: &Server) -> App {
    let mut app = App::load(dir).unwrap();
    app.api = Some(api(server));
    app.config.volume = "v".into();
    app
}
fn fixture_keys(app: &App) {
    fs::write(&app.config.ssh_key, "test-key").unwrap();
    fs::write(
        format!("{}.pub", app.config.ssh_key),
        "ssh-ed25519 test-public-key",
    )
    .unwrap();
}
fn gpu(id: &str, price: f64, memory: i64, dc: &str) -> Gpu {
    Gpu {
        id: id.into(),
        manufacturer: "NVIDIA".into(),
        secure: true,
        memory,
        price: Price { secure: price },
        data_centers: vec![DataCenter {
            id: dc.into(),
            availability: "LOW".into(),
        }],
        ..Gpu::default()
    }
}
fn volume() -> Value {
    json!({"id":"v","name":"model-cache","size":100,"dataCenter":"TEST"})
}
fn catalog() -> Value {
    json!({"gpus":[gpu("small",0.4,24,"TEST"),gpu("medium",3.0,48,"TEST"),gpu("medium-fallback",2.5,48,"TEST"),gpu("large",4.0,96,"TEST")]})
}
fn deployment() -> Deployment {
    Deployment {
        model: "my-model".into(),
        engine: "llama.cpp".into(),
        target: "/home/gpu/models/custom.gguf".into(),
        context: 4096,
        ..Deployment::default()
    }
}
async fn dispatch(app: &mut App, args: &[&str]) -> Result<()> {
    let cli = Cli::try_parse_from(std::iter::once("fastgpu").chain(args.iter().copied()))?;
    if let Some(command) = cli.command {
        app.dispatch(command).await?;
    }
    Ok(())
}

#[tokio::test]
async fn init_resets_saved_images_to_latest_unless_explicitly_overridden() {
    let server = server(|r| {
        assert_eq!(r.path, "/network-volumes");
        ok(json!({"networkVolumes":[volume()]}))
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut initial = app(dir.path(), &server);
    initial.config.image = "example/workspace@sha256:old-image".into();
    initial.save_config().unwrap();
    fixture_keys(&initial);
    for (args, expected) in [
        (vec!["init"], "felipeoperti/fastgpu-workspace:latest"),
        (
            vec!["init", "--image", "example/workspace:custom"],
            "example/workspace:custom",
        ),
        (vec!["init"], "felipeoperti/fastgpu-workspace:latest"),
    ] {
        let mut app = app(dir.path(), &server);
        dispatch(&mut app, &args).await.unwrap();
        assert_eq!(app.config.image, expected);
        assert_eq!(App::load(dir.path()).unwrap().config.image, expected);
    }
}

#[test]
fn cli_definitions_and_help() {
    let mut root = Cli::command();
    root.clone().debug_assert();
    fn visit(cmd: &mut clap::Command, path: Vec<String>) {
        assert!(!cmd.render_help().to_string().is_empty());
        let mut args = path.clone();
        args.push("--help".into());
        let err = Cli::try_parse_from(&args).err().unwrap();
        assert_eq!(err.kind(), clap::error::ErrorKind::DisplayHelp, "{args:?}");
        for child in cmd.get_subcommands_mut().filter(|c| c.get_name() != "help") {
            let mut next = path.clone();
            next.push(child.get_name().into());
            visit(child, next);
        }
    }
    visit(&mut root, vec!["fastgpu".into()]);
    assert!(Cli::try_parse_from(["fastgpu", "volume", "list"]).is_ok());
    assert!(
        Cli::try_parse_from(["fastgpu", "help", "deploy"])
            .is_err_and(|e| e.kind() == clap::error::ErrorKind::DisplayHelp)
    );
    assert!(!root.render_help().to_string().contains("worker"));
}
#[test]
fn cli_rejects_extra_arguments_and_conflicting_sizes() {
    let sizes = ["--small", "--medium", "--large", "--xlarge"];
    for (i, a) in sizes.iter().enumerate() {
        for b in &sizes[i + 1..] {
            assert!(Cli::try_parse_from(["fastgpu", "up", a, b]).is_err());
        }
    }
    for args in [
        vec!["status", "extra"],
        vec!["code", "one", "two"],
        vec!["worker", "stop", "extra"],
        vec!["model", "pull", "one", "two"],
        vec!["up", "--bogus"],
    ] {
        assert!(Cli::try_parse_from(std::iter::once("fastgpu").chain(args)).is_err());
    }
}
#[test]
fn cheapest_compatible_gpu_and_architecture() {
    let input = vec![
        gpu("cheap-small", 0.1, 16, "TEST"),
        gpu("wrong-dc", 0.2, 48, "OTHER"),
        gpu("expensive", 0.8, 24, "TEST"),
        gpu("winner", 0.4, 48, "TEST"),
        gpu("Tesla V100", 0.1, 32, "TEST"),
        gpu("RTX 6000", 0.2, 48, "TEST"),
    ];
    let offers = eligible(input, "TEST", 24, 0.6);
    assert_eq!(offers.len(), 1);
    assert_eq!(offers[0].id, "winner");
}
#[test]
fn gpu_size_boundaries_and_medium_order() {
    let prices = [
        6.0, 3.25, 0.4, 3.0, 5.0, 1.49, 4.0, 5.01, 3.5, 2.75, 1.5, 3.49,
    ];
    for (size, expected) in [
        ("small", vec![0.4, 1.49]),
        ("medium", vec![3.0, 2.75, 3.25, 3.49, 1.5]),
        ("large", vec![3.5, 4.0, 5.0]),
        ("xlarge", vec![5.01, 6.0]),
    ] {
        let input = prices
            .iter()
            .map(|p| gpu(&p.to_string(), *p, 24, "TEST"))
            .collect();
        let offers = size_offers(eligible(input, "TEST", 24, 0.0), size).unwrap();
        assert_eq!(
            offers.iter().map(|g| g.price.secure).collect::<Vec<_>>(),
            expected
        );
    }
    assert!(size_offers(vec![], "invalid").is_err());
}
#[tokio::test]
async fn account_balance_uses_graphql_and_accepts_zero() {
    for balance in [12.34, 0.0, -0.25] {
        let server = server(move |r| {
            assert_eq!(r.method, "POST");
            assert_eq!(r.path, "/graphql");
            assert!(r.headers.contains("Bearer test-secret"));
            assert_eq!(
                r.body,
                json!({"query":"query { myself { clientBalance } }"})
            );
            ok(json!({"data":{"myself":{"clientBalance":balance}}}))
        })
        .await;
        let mut api = api(&server);
        api.base.push_str("/v2");
        assert_eq!(api.balance().await.unwrap(), balance);

        let dir = tempfile::tempdir().unwrap();
        let output = fixture_cli(dir.path(), &server, &["balance"]).await;
        assert!(output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .contains(&format!("\"balance_usd\": {balance}"))
        );
        assert!(!dir.path().join("profile").exists());
    }
}
#[tokio::test]
async fn account_balance_rejects_errors_and_missing_values() {
    for (status, body) in [
        (200, json!({"data":{"myself":null}})),
        (200, json!({"data":{"myself":{}}})),
        (200, json!({"data":{"myself":{"clientBalance":null}}})),
        (200, json!({"data":{"myself":{"clientBalance":"invalid"}}})),
        (
            200,
            json!({"data":{"myself":{"clientBalance":12.34}},"errors":[{"message":"test-secret private account detail"}]}),
        ),
        (401, json!({"detail":"test-secret unauthorized"})),
    ] {
        let server = server(move |_| response(status, body.clone())).await;
        let error = api(&server).balance().await.unwrap_err().to_string();
        assert!(!error.contains("test-secret"));
        assert!(!error.contains("private account detail"));
    }
}
#[tokio::test]
async fn pagination_and_no_retry_on_create() {
    let posts = Arc::new(Mutex::new(0));
    let count = posts.clone();
    let server = server(move |r| {
        assert!(r.headers.contains("Bearer test-secret"));
        if r.method == "POST" {
            *count.lock().unwrap() += 1;
            return response(503, json!({"detail":"test-secret unavailable"}));
        }
        if r.path.contains("cursor=next") {
            ok(json!({"pods":[{"id":"b"}]}))
        } else {
            ok(json!({"pods":[{"id":"a"}],"pagination":{"hasNextPage":true,"nextCursor":"next"}}))
        }
    })
    .await;
    let api = api(&server);
    assert_eq!(api.pods().await.unwrap().len(), 2);
    let error = api
        .request(Method::POST, "/pods", Some(&json!({"name":"test"})))
        .await
        .unwrap_err();
    assert_eq!(*posts.lock().unwrap(), 1);
    assert!(!error.to_string().contains("test-secret"));
    assert!(is_status(&error, 503));
}
#[tokio::test]
async fn pagination_loop_is_rejected() {
    let server =
        server(|_| ok(json!({"pods":[],"pagination":{"hasNextPage":true,"nextCursor":"same"}})))
            .await;
    assert!(
        api(&server)
            .pods()
            .await
            .unwrap_err()
            .to_string()
            .contains("pagination")
    );
}
#[tokio::test]
async fn transient_get_retries_but_redirect_does_not() {
    let n = Arc::new(Mutex::new(0));
    let count = n.clone();
    let server = server(move |_| {
        let mut n = count.lock().unwrap();
        *n += 1;
        if *n < 3 {
            response(503, json!({}))
        } else {
            ok(json!({"pods":[]}))
        }
    })
    .await;
    assert!(api(&server).pods().await.is_ok());
    assert_eq!(*n.lock().unwrap(), 3);
    let redirect = super::tests::server(|_| Response {
        status: 302,
        headers: "Location: http://127.0.0.1:1/\r\n".into(),
        body: vec![],
    })
    .await;
    assert!(is_status(&api(&redirect).pods().await.unwrap_err(), 302));
}
#[test]
fn profile_defaults_legacy_json_and_permissions() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("config.json"),
        r#"{"image":"previous-image","volume":"v","local_port":9090}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("state.json"),
        r#"{"pod_id":"p","volume_id":"v","managed":true,"pending_name":"","tunnel_port":8080}"#,
    )
    .unwrap();
    let app = App::load(dir.path()).unwrap();
    assert_eq!(app.config.min_vram_gb, 24);
    assert_eq!(app.config.local_port, 9090);
    assert_eq!(app.state.pod_id, "p");
    assert_eq!(app.config.image, "previous-image");
    app.save_config().unwrap();
    app.save_state().unwrap();
    for name in ["config.json", "state.json"] {
        assert_eq!(
            fs::metadata(dir.path().join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let value: Value =
        serde_json::from_slice(&fs::read(dir.path().join("config.json")).unwrap()).unwrap();
    assert!(value.get("api_key").is_none());
}
#[test]
fn profile_lock_and_atomic_json() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = App::load(dir.path()).unwrap();
    let mut b = App::load(dir.path()).unwrap();
    a.acquire().unwrap();
    a.acquire().unwrap();
    assert!(b.acquire().is_err());
    drop(a);
    b.acquire().unwrap();
    b.save_state().unwrap();
    assert_eq!(
        fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(".gpu-"))
            .count(),
        0
    );
}
#[tokio::test]
async fn startup_capacity_retries_stay_in_size() {
    for (args, expected) in [
        (vec!["up"], vec!["small"]),
        (vec!["up", "--medium"], vec!["medium", "medium-fallback"]),
    ] {
        let requests = Arc::new(Mutex::new(vec![]));
        let seen = requests.clone();
        let server = server(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("POST", "/pods") => {
                seen.lock()
                    .unwrap()
                    .push(r.body["gpu"]["id"].as_str().unwrap().to_string());
                response(400, json!({"detail":"capacity exhausted"}))
            }
            ("GET", "/network-volumes/v") => ok(volume()),
            ("GET", "/pods?includeClusterPods=true") => ok(json!({"pods":[]})),

            _ if r.path.starts_with("/catalog/gpus?") => ok(catalog()),
            _ => panic!("unexpected request"),
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), &server);
        fixture_keys(&app);
        assert!(capacity_rejected(
            &dispatch(&mut app, &args).await.unwrap_err()
        ));
        assert_eq!(*requests.lock().unwrap(), expected);
        assert!(app.state.pending_name.is_empty());
    }
}
#[tokio::test]
async fn startup_dry_run_is_read_only_and_empty_tier_fails() {
    let server = server(|r| {
        assert_eq!(r.method, "GET");
        match r.path.as_str() {
            "/network-volumes/v" => ok(volume()),
            "/pods?includeClusterPods=true" => ok(json!({"pods":[]})),
            _ => ok(catalog()),
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path(), &server);
    dispatch(&mut app, &["up", "--dry-run", "--medium"])
        .await
        .unwrap();
    assert!(!Path::new(&app.config.ssh_key).exists());
    assert!(!dir.path().join("state.json").exists());
    assert!(
        dispatch(
            &mut app,
            &["up", "--dry-run", "--xlarge", "--max-price", "5"]
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("no compatible xlarge")
    );
}
#[tokio::test]
async fn startup_blocks_existing_unselected_pods_across_pages() {
    for status in ["RUNNING", "EXITED", "CREATED"] {
        let server = server(move |r| {
            assert_eq!(r.method, "GET");
            assert!(r.path.starts_with("/pods"));
            ok(if r.path.contains("cursor") {
                json!({"pods":[{"id":"p","name":"gpu-existing","status":status}]})
            } else {
                json!({"pods":[],"pagination":{"hasNextPage":true,"nextCursor":"next"}})
            })
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        assert!(
            app(dir.path(), &server)
                .up("large", false)
                .await
                .unwrap_err()
                .to_string()
                .contains("already active")
        );
    }
}
#[tokio::test]
async fn startup_fails_closed_when_listing_fails() {
    let server = server(|r| {
        assert_eq!(r.path, "/pods?includeClusterPods=true");
        response(403, json!({}))
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    assert!(is_status(
        &app(dir.path(), &server)
            .up("small", false)
            .await
            .unwrap_err(),
        403
    ));
}
#[tokio::test]
async fn actual_price_cap_terminates_only_created_pod() {
    let deleted = Arc::new(Mutex::new(false));
    let seen = deleted.clone();
    let server = server(move |r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/network-volumes/v") => ok(volume()),
        ("GET", "/pods?includeClusterPods=true") => ok(json!({"pods":[]})),

        ("POST", "/pods") => ok(json!({"id":"p","cost":2.0})),
        ("DELETE", "/pods/p") => {
            *seen.lock().unwrap() = true;
            response(204, Value::Null)
        }
        _ if r.path.starts_with("/catalog/gpus?") => ok(catalog()),
        _ => panic!("unexpected request"),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path(), &server);
    fixture_keys(&app);
    app.config.max_price = 1.0;
    assert!(
        app.up("small", false)
            .await
            .unwrap_err()
            .to_string()
            .contains("Pod terminated")
    );
    assert!(*deleted.lock().unwrap());
    assert!(app.state.pod_id.is_empty());
}
#[test]
fn capacity_rejection_does_not_retry_ambiguous_errors() {
    for detail in [
        "insufficient capacity",
        "There are no longer any instances available with the requested specifications.",
    ] {
        assert!(capacity_rejected(
            &ApiError {
                status: 400,
                detail: detail.into()
            }
            .into()
        ));
    }
    for (status, detail) in [(503, "capacity unknown"), (400, "invalid image")] {
        assert!(!capacity_rejected(
            &ApiError {
                status,
                detail: detail.into()
            }
            .into()
        ));
    }
    assert!(!capacity_rejected(&anyhow::anyhow!("timeout")));
}
#[test]
fn paths_and_shell_quoting_round_trip() {
    for bad in ["../../etc", "vol:../etc", "/root", "home:a\nb", "vol:\0"] {
        assert!(remote_path(bad).is_err());
    }
    assert_eq!(
        remote_path("home:project with spaces").unwrap(),
        "/home/gpu/project with spaces"
    );
    let args = [
        "spaces here",
        "quote'back",
        "$(printf injected)",
        "semi;colon",
        "",
    ];
    let out = std::process::Command::new("bash")
        .args(["-c", &format!("printf '%s\\n' {}", shell_words(&args))])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        args.join("\n") + "\n"
    );
}
#[test]
fn contained_paths_reject_symlink_escape() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let file = root.path().join("my model.gguf");
    fs::write(&file, "GGUF").unwrap();
    assert_eq!(contained_path(root.path(), &file).unwrap(), file);
    let link = root.path().join("escape");
    symlink(outside.path(), &link).unwrap();
    assert!(contained_path(root.path(), &link).is_err());
    for bad in [
        "/tmp/model.gguf",
        "/workspace/../root/model.gguf",
        "vol:../bad",
        "/workspace-other/file",
    ] {
        assert!(model_path(bad).is_err());
    }
}
#[test]
fn gguf_fingerprint_tracks_changes_and_rejects_invalid_header() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("model.gguf");
    let cache = dir.path().join("checks");
    fs::write(&file, format!("GGUF{}", "a".repeat(64))).unwrap();
    let first = gguf_fingerprint(&file, &cache).unwrap();
    assert_eq!(gguf_fingerprint(&file, &cache).unwrap(), first);
    fs::write(&file, format!("GGUF{}", "b".repeat(65))).unwrap();
    assert_ne!(gguf_fingerprint(&file, &cache).unwrap(), first);
    fs::write(&file, "invalid".repeat(10)).unwrap();
    assert!(gguf_fingerprint(&file, &cache).is_err());
}
#[test]
fn split_gguf_fingerprint_checks_every_part() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("checks");
    let files: Vec<_> = (1..=3)
        .map(|index| dir.path().join(format!("model-{index:05}-of-00003.gguf")))
        .collect();
    fs::write(&files[0], format!("GGUF{}", "a".repeat(64))).unwrap();
    assert!(gguf_fingerprint(&files[0], &cache).is_err());
    for file in &files[1..] {
        fs::write(file, format!("GGUF{}", "b".repeat(64))).unwrap();
    }
    let first = gguf_fingerprint(&files[0], &cache).unwrap();
    assert_eq!(gguf_fingerprint(&files[0], &cache).unwrap(), first);
    fs::write(&files[1], format!("GGUF{}", "c".repeat(65))).unwrap();
    assert_ne!(gguf_fingerprint(&files[0], &cache).unwrap(), first);
    assert!(gguf_fingerprint(&files[1], &cache).is_err());
    fs::remove_file(&files[2]).unwrap();
    assert!(gguf_fingerprint(&files[0], &cache).is_err());
    let outside = tempfile::tempdir().unwrap();
    let escaped = outside.path().join("part.gguf");
    fs::write(&escaped, format!("GGUF{}", "d".repeat(64))).unwrap();
    symlink(escaped, &files[2]).unwrap();
    assert!(gguf_fingerprint(&files[0], &cache).is_err());
}
#[test]
fn deployment_validation_and_reserved_arguments() {
    let base = deployment();
    validate_deployment(&base).unwrap();
    for arg in [
        "--host=0.0.0.0",
        "--port",
        "--ctx_size=4096",
        "--served-model-name=other",
        "--ho=0.0.0.0",
        "--config=other.yaml",
        "-m",
        "--ssl-keyfile=x",
    ] {
        let mut d = base.clone();
        d.args = vec![arg.into()];
        assert!(validate_deployment(&d).is_err(), "{arg}");
    }
    let mut d = base.clone();
    d.args = ["--threads", "4", "--n-gpu-layers", "-1"]
        .map(str::to_string)
        .into();
    validate_deployment(&d).unwrap();
    let mut d = base.clone();
    d.engine = "vllm".into();
    assert!(validate_deployment(&d).is_err());
    d.engine = "ollama".into();
    assert!(validate_deployment(&d).is_err());
    assert!(serde_json::from_value::<Deployment>(json!({"unexpected":"field"})).is_err());
    assert!(serde_json::from_value::<Deployment>(json!({"args":null})).is_ok());
}
#[test]
fn preset_validation_and_model_names() {
    for alias in preset_aliases() {
        valid_model(alias).unwrap();
        let mut d = deployment();
        d.target = alias.into();
        d.model = alias.into();
        assert!(validate_deployment(&d).is_err());
        d.context = Config::default().context_tokens;
        assert_eq!(d.context, 131072);
        assert!(check_context(&d, Some(8192)).is_err());
        assert!(check_context(&d, None).is_err());
        check_context(&d, Some(131072)).unwrap();
        validate_deployment(&d).unwrap();
        d.engine = "vllm".into();
        assert!(validate_deployment(&d).is_err());
    }
    assert!(valid_model("unknown").is_err());
    assert_eq!(default_model_name("/home/gpu/My Model.gguf"), "my-model");
    assert_eq!(default_model_name("..."), "model");
}
#[test]
fn engine_commands_keep_context_alias_and_quantize_preset_cache() {
    for (alias, minimum) in [(MODEL_ALIAS, 24), ("qwen4-35b-a3b", 48)] {
        let mut d = deployment();
        d.context = Config::default().context_tokens;
        d.target = alias.into();
        let model = preset(alias).unwrap();
        assert_eq!(model.min_vram_gb, minimum);
        let (name, args) = engine_command(&d);
        assert_eq!(name, "llama-server");
        assert!(args.contains(&format!("{MODEL_DIR}/{}", model.files[0].file)));
        assert!(args.contains(&"127.0.0.1".into()));
        assert!(args.contains(&d.model));
        for pair in [
            ["--ctx-size", "131072"],
            ["--cache-type-k", "q8_0"],
            ["--cache-type-v", "q8_0"],
            ["--flash-attn", "on"],
            ["--fit", "off"],
        ] {
            assert!(args.windows(2).any(|w| w == pair));
        }
    }
    let d = deployment();
    assert!(engine_command(&d).1.contains(&d.target));
}
#[tokio::test]
async fn readiness_requires_alias() {
    let alias = Arc::new(Mutex::new("wrong".to_string()));
    let value = alias.clone();
    let server = server(move |r| {
        if r.path == "/health" {
            return ok(json!({"status":"ok"}));
        }
        ok(json!({"data":[{"id":*value.lock().unwrap()}]}))
    })
    .await;
    assert!(ready_model(&server.url, "my-model").await.is_err());
    *alias.lock().unwrap() = "my-model".into();
    ready_model(&server.url, "my-model").await.unwrap();
}
#[tokio::test]
async fn preset_downloads_resume_restart_verify_and_reuse() {
    for alias in preset_aliases() {
        for mode in ["resume", "restart", "bad checksum", "bad range"] {
            let data = format!("GGUF{}", alias.repeat(8)).into_bytes();
            let served = data.clone();
            let n = Arc::new(Mutex::new(0));
            let requests = n.clone();
            let server = server(move |r| {
                *requests.lock().unwrap() += 1;
                assert!(r.headers.to_lowercase().contains("range: bytes=8-"));
                if mode == "restart" {
                    return Response {
                        status: 200,
                        headers: String::new(),
                        body: served.clone(),
                    };
                }
                Response {
                    status: 206,
                    headers: format!(
                        "Content-Range: bytes {}-{}/{}\r\n",
                        if mode == "bad range" { 0 } else { 8 },
                        served.len() - 1,
                        served.len()
                    ),
                    body: served[8..].to_vec(),
                }
            })
            .await;
            let mut model = preset(alias).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let last = model.files.len() - 1;
            for (index, file) in model.files.iter_mut().enumerate() {
                file.url = format!("{}/{}", server.url, file.file);
                file.size = data.len() as u64;
                file.sha256 = if mode == "bad checksum" && index == last {
                    "0".repeat(64)
                } else {
                    format!("{:x}", Sha256::digest(&data))
                };
                let path = dir.path().join(&file.file);
                fs::write(format!("{}.partial", path.display()), &data[..8]).unwrap();
            }
            let result = download_model(dir.path(), &model).await;
            if mode.starts_with("bad") {
                assert!(result.is_err());
                assert!(!dir.path().join(&model.files[last].file).exists());
                if mode == "bad checksum" && last > 0 {
                    assert!(dir.path().join(&model.files[0].file).exists());
                }
                continue;
            }
            result.unwrap();
            for file in &model.files {
                let path = dir.path().join(&file.file);
                assert_eq!(fs::read(&path).unwrap(), data);
                assert!(!Path::new(&format!("{}.partial", path.display())).exists());
            }
            download_model(dir.path(), &model).await.unwrap();
            assert_eq!(*n.lock().unwrap(), model.files.len());
            let file = &mut model.files[last];
            file.sha256 = "0".repeat(64);
            assert!(verify_model(&dir.path().join(&file.file), file).is_err());
            assert!(download_model(dir.path(), &model).await.is_err());
        }
    }
}
#[tokio::test]
async fn subprocess_exit_status_is_preserved() {
    let error = process::run(
        tokio::process::Command::new("sh").args(["-c", "exit 37"]),
        None,
        false,
        false,
    )
    .await
    .unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<process::CommandFailure>()
            .unwrap()
            .code,
        37
    );
}

// Run command fixtures in child test processes so PATH/HOME never change in
// concurrently executing tests. Only this test helper accepts a mock API URL.
#[tokio::test]
async fn subprocess_fixture() {
    let Ok(arguments) = std::env::var("FASTGPU_TEST_ARGUMENTS") else {
        return;
    };
    let dir = std::env::var("GPU_CONFIG_DIR").unwrap();
    let mut app = App::load(Path::new(&dir)).unwrap();
    app.api = Some(Api {
        base: std::env::var("FASTGPU_TEST_API").unwrap(),
        key: "test-secret".into(),
        http: Client::new(),
    });
    let args: Vec<String> = serde_json::from_str(&arguments).unwrap();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if let Err(error) = dispatch(&mut app, &args).await {
        eprintln!("fastgpu: {error:#}");
        std::process::exit(
            error
                .downcast_ref::<process::CommandFailure>()
                .map_or(1, |e| e.code),
        );
    }
}
fn stub_program(dir: &Path, name: &str, script: &str) {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}
async fn fixture_cli(dir: &Path, server: &Server, args: &[&str]) -> std::process::Output {
    fixture_at(dir, dir, server, args).await
}
async fn fixture_at(
    dir: &Path,
    cwd: &Path,
    server: &Server,
    args: &[&str],
) -> std::process::Output {
    tokio::process::Command::new(std::env::current_exe().unwrap())
        .current_dir(cwd)
        .args(["--exact", "tests::subprocess_fixture", "--nocapture"])
        .env(
            "FASTGPU_TEST_ARGUMENTS",
            serde_json::to_string(args).unwrap(),
        )
        .env("FASTGPU_TEST_API", &server.url)
        .env("GPU_CONFIG_DIR", dir.join("profile"))
        .env("HOME", dir)
        .env(
            "PATH",
            format!(
                "{}:{}",
                dir.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .env("FASTGPU_TEST_CAPTURE", dir.join("arguments"))
        .kill_on_drop(true)
        .output()
        .await
        .unwrap()
}
fn selected_fixture(dir: &Path) {
    let mut app = App::load(&dir.join("profile")).unwrap();
    app.state = State {
        pod_id: "p".into(),
        managed: true,
        ..State::default()
    };
    app.save_state().unwrap();
}
fn running_pod() -> Value {
    json!({"id":"p","status":"RUNNING","gpu":{"memory":24},"mounts":{"network":[{"volumeId":"v","path":DATA_DIR}]},"ssh":{"direct":{"host":"203.0.113.10","port":22022}}})
}
#[tokio::test]
async fn startup_creates_a_pod_without_preparing_models() {
    let server = server(|r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/network-volumes/v") => ok(volume()),
        ("GET", "/pods?includeClusterPods=true") => ok(json!({"pods":[]})),

        ("GET", path) if path.starts_with("/catalog/gpus?") => ok(catalog()),
        ("POST", "/pods") | ("GET", "/pods/p") => ok(running_pod()),
        _ => panic!("unexpected {} {}", r.method, r.path),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let mut app = App::load(&profile).unwrap();
    app.config.volume = "v".into();
    app.save_config().unwrap();
    fixture_keys(&app);
    stub_program(
        dir.path(),
        "ssh",
        "printf '%s\\n' \"$@\" >> \"$FASTGPU_TEST_CAPTURE\"\nfor arg do case \"$arg\" in *--version*) echo 'fastgpu version 0.6.0';; esac; done",
    );
    let output = fixture_cli(dir.path(), &server, &["up"]).await;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(App::load(&profile).unwrap().state.pod_id, "p");
    let captured = fs::read_to_string(dir.path().join("arguments")).unwrap();
    assert!(captured.contains("/run/gpu/ready"));
    assert!(!captured.contains("prepare"), "{captured}");
}

#[tokio::test]
async fn code_opens_home_or_project_preserving_ssh_config() {
    let server = server(|r| {
        assert_eq!(r.path, "/pods/p");
        ok(running_pod())
    })
    .await;
    for (folder, expected) in [
        ("", "/home/gpu"),
        ("projects/demo", "/home/gpu/projects/demo"),
        ("home:project with spaces", "/home/gpu/project with spaces"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        selected_fixture(dir.path());
        stub_program(dir.path(), "ssh", "exit 0");
        stub_program(
            dir.path(),
            "code",
            "printf '%s\\n' \"$@\" > \"$FASTGPU_TEST_CAPTURE\"",
        );
        fs::create_dir_all(dir.path().join(".ssh")).unwrap();
        fs::write(
            dir.path().join(".ssh/config"),
            "Host existing\n  HostName example.invalid\n",
        )
        .unwrap();
        let args = if folder.is_empty() {
            vec!["code"]
        } else {
            vec!["code", folder]
        };
        let output = fixture_cli(dir.path(), &server, &args).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("arguments")).unwrap(),
            format!("--new-window\n--remote\nssh-remote+gpu-p\n{expected}\n")
        );
        let config = fs::read_to_string(dir.path().join(".ssh/config")).unwrap();
        assert!(config.starts_with("Include "));
        assert!(config.contains("Host existing"));
    }
}
#[tokio::test]
async fn shell_propagates_status_and_transfer_preserves_arguments() {
    let server = server(|r| {
        assert_eq!(r.path, "/pods/p");
        ok(running_pod())
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    selected_fixture(dir.path());
    stub_program(
        dir.path(),
        "ssh",
        "printf '%s\\n' \"$@\" > \"$FASTGPU_TEST_CAPTURE\"\nexit 37",
    );
    let output = fixture_cli(
        dir.path(),
        &server,
        &[
            "shell",
            "home:project with spaces",
            "--",
            "python",
            "-c",
            "print('hello')",
        ],
    )
    .await;
    assert_eq!(output.status.code(), Some(37));
    let captured = fs::read_to_string(dir.path().join("arguments")).unwrap();
    assert!(captured.contains("BatchMode=yes"));
    assert!(captured.contains("project with spaces"));
    stub_program(dir.path(), "ssh", "exit 0");
    stub_program(
        dir.path(),
        "rsync",
        "printf '%s\\n' \"$@\" > \"$FASTGPU_TEST_CAPTURE\"",
    );
    let local = dir.path().join("project with spaces");
    fs::create_dir(&local).unwrap();
    let output = fixture_cli(
        dir.path(),
        &server,
        &[
            "push",
            &format!("{}/", local.display()),
            "home:project with spaces",
        ],
    )
    .await;
    assert!(output.status.success());
    let args = fs::read_to_string(dir.path().join("arguments")).unwrap();
    assert!(args.contains("--protect-args\n"));
    assert!(!args.contains("--delete"));
    assert!(args.contains("--exclude\n.env\n"));
    assert!(args.contains(&format!("{}/\n", local.display())));
    assert!(args.ends_with("gpu-p:/home/gpu/project with spaces/\n"));
    let output = fixture_cli(
        dir.path(),
        &server,
        &["pull", "/tmp/job with spaces/", local.to_str().unwrap()],
    )
    .await;
    assert!(output.status.success());
    let args = fs::read_to_string(dir.path().join("arguments")).unwrap();
    assert!(args.ends_with(&format!(
        "gpu-p:/tmp/job with spaces/\n{}/\n",
        local.display()
    )));
    assert_eq!(transfer_path("/tmp/a/../b").unwrap(), "/tmp/b");
    assert!(transfer_path("/tmp/b\n").is_err());
    assert!(transfer_path("vol:../outside").is_err());
}

#[tokio::test]
async fn cancelled_subprocess_is_killed() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let mut command = tokio::process::Command::new("sh");
    command
        .args(["-c", "echo $$ > \"$1\"; exec sleep 30", "fixture"])
        .arg(&pid_file);
    let task = tokio::spawn(async move { process::run(&mut command, None, true, false).await });
    tokio::time::timeout(Duration::from_secs(3), async {
        while !pid_file.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let pid: i32 = fs::read_to_string(pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    task.abort();
    let _ = task.await;
    tokio::time::timeout(Duration::from_secs(3), async {
        // Tokio reaps dropped child processes; wait until the PID disappears.
        while Path::new(&format!("/proc/{pid}")).exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[test]
fn public_commands_are_limited_to_the_requested_set() {
    let root = Cli::command();
    let mut names: Vec<_> = root
        .get_subcommands()
        .filter(|c| !c.is_hide_set())
        .map(|c| c.get_name())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "balance", "clone", "code", "config", "deploy", "down", "init", "pull", "push", "run",
            "shell", "status", "undeploy", "up", "venv", "volume"
        ]
    );
    for removed in [
        "models", "volumes", "pods", "use", "stop", "recover", "model", "tunnel", "logs", "doctor",
        "cost", "regions", "info", "connect",
    ] {
        assert!(Cli::try_parse_from(["fastgpu", removed]).is_err());
    }
    let cli = Cli::try_parse_from([
        "fastgpu", "shell", "my-repo", "--", "python", "-c", "print(1)", "--help",
    ])
    .unwrap();
    match cli.command.unwrap() {
        Commands::Shell {
            directory, command, ..
        } => {
            assert_eq!(directory.as_deref(), Some("my-repo"));
            assert_eq!(command, ["python", "-c", "print(1)", "--help"]);
        }
        _ => panic!(),
    }
}

#[test]
fn environment_values_are_literal_and_errors_do_not_expose_values() {
    use crate::environment::parse_environment;
    let env = parse_environment("# comment\nHF_TOKEN='example token'\nEMPTY=\nexport TEXT=\"$(touch /tmp/injected) # literal\"\nURL=https://example.invalid/?a=b\nHF_TOKEN=last\n").unwrap();
    assert_eq!(env["HF_TOKEN"], "last");
    assert_eq!(env["EMPTY"], "");
    assert_eq!(env["TEXT"], "$(touch /tmp/injected) # literal");
    assert_eq!(env["URL"], "https://example.invalid/?a=b");
    for line in [
        "1BAD=private-value",
        "BAD-NAME=private-value",
        "private-value",
        "TOKEN='private-value",
        "HOME=private-value",
        "PUBLIC_KEY=private-value",
    ] {
        let error = parse_environment(line).unwrap_err().to_string();
        assert!(!error.contains("private-value"), "{error}");
    }
}

#[tokio::test]
async fn json_init_creates_private_environment_and_config_never_prints_values() {
    let server = server(|r| {
        assert_eq!(r.path, "/network-volumes");
        ok(json!({"networkVolumes":[volume()]}))
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path(), &server);
    fixture_keys(&app);
    crate::output::OUTPUT
        .scope(
            std::cell::RefCell::new(crate::output::Output::default()),
            async {
                dispatch(&mut app, &["init"]).await.unwrap();
                let path = dir.path().join("pod.env");
                assert_eq!(
                    fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                    0o600
                );
                atomic_file(&path, b"HF_TOKEN=private-value\n").unwrap();
                let result = dispatch(&mut app, &["config"]).await;
                let value = crate::output::envelope(&result);
                assert!(!value.to_string().contains("private-value"));
                assert_eq!(value["data"]["container_disk_gb"], 200);
                assert_eq!(value["data"]["volume"], "v");
                dispatch(&mut app, &["init"]).await.unwrap();
                assert_eq!(
                    fs::read_to_string(&path).unwrap(),
                    "HF_TOKEN=private-value\n"
                );
                let result = dispatch(&mut app, &["venv"]).await;
                assert_eq!(
                    crate::output::envelope(&result)["error"]["code"],
                    "INVALID_ARGUMENT"
                );
            },
        )
        .await;
}

#[tokio::test]
async fn startup_mounts_the_volume_and_passes_the_container_disk_and_environment() {
    for disk in [200, 320] {
        let server = server(move |r| match (r.method.as_str(), r.path.as_str()) {
            ("GET", "/network-volumes/v") => ok(volume()),
            ("GET", "/pods?includeClusterPods=true") => ok(json!({"pods":[]})),
            ("GET", path) if path.starts_with("/catalog/gpus?") => ok(catalog()),
            ("POST", "/pods") => {
                assert_eq!(r.body["disk"], disk);
                assert_eq!(r.body["env"]["CUSTOM_VALUE"], "literal $value");
                assert!(r.body["env"].get("RUNPOD_API_KEY").is_none());
                assert_eq!(
                    r.body["mounts"],
                    json!({"network":[{"volumeId":"v","path":"/home/gpu/data"}]})
                );
                assert_eq!(r.body["gpu"]["count"], 1);
                assert_eq!(r.body["dataCenterIds"], json!(["TEST"]));
                ok(running_pod())
            }
            ("GET", "/pods/p") => ok(running_pod()),
            _ => panic!("unexpected {} {}", r.method, r.path),
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        let mut app = App::load(&profile).unwrap();
        app.config.volume = "v".into();
        app.save_config().unwrap();
        fixture_keys(&app);
        atomic_file(&profile.join("pod.env"), b"CUSTOM_VALUE='literal $value'\n").unwrap();
        stub_program(dir.path(), "ssh", "exit 0");
        let mut args = vec!["up"];
        if disk == 320 {
            args.extend(["--disk", "320"]);
        }
        let output = fixture_cli(dir.path(), &server, &args).await;
        assert!(output.status.success(), "{output:?}");
        assert!(!String::from_utf8_lossy(&output.stdout).contains("literal $value"));
        assert!(!String::from_utf8_lossy(&output.stderr).contains("literal $value"));
    }
}

#[tokio::test]
async fn uncertain_creation_cannot_create_a_second_pod_until_down() {
    let posts = Arc::new(Mutex::new(0));
    let seen = posts.clone();
    let server = server(move |r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/network-volumes/v") => ok(volume()),
        ("GET", "/pods?includeClusterPods=true") => ok(json!({"pods":[]})),
        ("POST", "/pods") => {
            *seen.lock().unwrap() += 1;
            response(503, json!({}))
        }
        ("GET", path) if path.starts_with("/catalog/gpus?") => ok(catalog()),
        _ => panic!("unexpected request"),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path(), &server);
    fixture_keys(&app);
    assert!(app.up("small", false).await.is_err());
    assert!(!app.state.pending_name.is_empty());
    assert!(
        app.up("small", false)
            .await
            .unwrap_err()
            .to_string()
            .contains("uncertain")
    );
    assert_eq!(*posts.lock().unwrap(), 1);
    app.down(false).await.unwrap();
    assert!(app.state.pending_name.is_empty());
}

#[tokio::test]
async fn up_also_refuses_the_selected_pod_and_unmanaged_names() {
    for status in ["RUNNING", "EXITED", "CREATED"] {
        let server = server(move |r| {
            assert_eq!(r.path, "/pods?includeClusterPods=true");
            assert_eq!(r.method, "GET");
            ok(json!({"pods":[{"id":"p","name":"user-created","status":status}]}))
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), &server);
        app.state.pod_id = "p".into();
        assert!(
            app.up("small", false)
                .await
                .unwrap_err()
                .to_string()
                .contains("already active")
        );
        assert!(
            app.up("small", true)
                .await
                .unwrap_err()
                .to_string()
                .contains("already active")
        );
    }
}

#[tokio::test]
async fn down_all_deletes_every_pod_across_pages_without_local_state() {
    let deleted = Arc::new(Mutex::new(Vec::new()));
    let seen = deleted.clone();
    let server = server(move |r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/pods?includeClusterPods=true") => ok(json!({"pods":[{"id":"first","name":"user-created"}],"pagination":{"hasNextPage":true,"nextCursor":"next"}})),
        ("GET", "/pods?includeClusterPods=true&cursor=next") => ok(json!({"pods":[{"id":"second","status":"EXITED"}]})),
        ("DELETE", path) => { seen.lock().unwrap().push(path.to_string()); response(204, Value::Null) },
        ("GET", "/pods/first" | "/pods/second") => response(404, Value::Null),
        _ => panic!("unexpected request"),
    }).await;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path(), &server);
    app.down(true).await.unwrap();
    assert_eq!(*deleted.lock().unwrap(), ["/pods/first", "/pods/second"]);
    assert!(App::load(dir.path()).unwrap().state.pod_id.is_empty());
}

#[tokio::test]
async fn down_attempts_remaining_pods_after_a_deletion_failure_and_keeps_state() {
    let deleted = Arc::new(Mutex::new(Vec::new()));
    let seen = deleted.clone();
    let server = server(move |r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/pods?includeClusterPods=true") => {
            ok(json!({"pods":[{"id":"first"},{"id":"second"}]}))
        }
        ("DELETE", path) => {
            seen.lock().unwrap().push(path.to_string());
            response(if path.ends_with("first") { 403 } else { 204 }, Value::Null)
        }
        ("GET", "/pods/second") => response(404, Value::Null),
        _ => panic!("unexpected request"),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path(), &server);
    app.state.pod_id = "first".into();
    app.save_state().unwrap();
    assert!(
        app.down(true)
            .await
            .unwrap_err()
            .to_string()
            .contains("could not terminate requested Pods")
    );
    assert_eq!(*deleted.lock().unwrap(), ["/pods/first", "/pods/second"]);
    assert_eq!(App::load(dir.path()).unwrap().state.pod_id, "first");
}

#[test]
fn clone_urls_keep_credentials_local_and_resolve_repository_names() {
    use crate::clone::repository_name;
    for url in [
        "https://github.com/example/my-repo.git",
        "git@github.com:example/my-repo.git",
        "ssh://git@example.invalid:2222/example/my-repo.git/",
    ] {
        assert_eq!(repository_name(url).unwrap(), "my-repo");
    }
    for url in [
        "https://user:token@example.invalid/repo.git",
        "https://example.invalid/repo.git?token=secret",
        "file:///tmp/repo",
        "-option:repo",
        "helper::team/repo",
        "git@example.invalid:../..",
        "https://example.invalid/.git",
        "ssh://example.invalid/repo\n",
    ] {
        assert!(repository_name(url).is_err(), "{url}");
    }
}

#[tokio::test]
async fn status_lists_account_pods_even_without_a_selected_pod_and_omits_secrets() {
    let server = server(|r| {
        assert_eq!(r.path, "/pods?includeClusterPods=true");
        ok(json!({"pods":[{"id":"foreign","env":{"TOKEN":"private-value"},"registry":{"password":"private-value"}}]}))
    }).await;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path(), &server);
    crate::output::OUTPUT
        .scope(
            std::cell::RefCell::new(crate::output::Output::default()),
            async {
                let result = dispatch(&mut app, &["status"]).await;
                let value = crate::output::envelope(&result);
                assert_eq!(value["data"]["pods"][0]["id"], "foreign");
                assert!(!value.to_string().contains("private-value"));
            },
        )
        .await;
    assert!(!dir.path().join("state.json").exists());
}

#[tokio::test]
async fn clone_transfers_a_real_repository_without_copying_local_credentials() {
    for populated in [false, true] {
        let server = server(|r| {
            assert_eq!(r.path, "/pods/p");
            ok(running_pod())
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        selected_fixture(dir.path());
        let source = dir.path().join("source");
        fs::create_dir(&source).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("/usr/bin/git")
                .arg("-C")
                .arg(&source)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        };
        git(&["init", "-b", "main"]);
        if populated {
            fs::write(source.join("README.md"), "fixture repository\n").unwrap();
            git(&["add", "README.md"]);
            git(&[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-m",
                "Fixture",
            ]);
            git(&["branch", "feature"]);
            git(&["tag", "v1"]);
        }
        fs::write(
            dir.path().join(".git-credentials"),
            "private-local-credential",
        )
        .unwrap();
        let pod_home = dir.path().join("pod-home");
        fs::create_dir(&pod_home).unwrap();
        stub_program(
            dir.path(),
            "git",
            &format!(
                "if [ \"$1\" = clone ]; then\n test -f \"$HOME/.git-credentials\" || exit 80\n printf authenticated > \"$HOME/authenticated\"\n exec /usr/bin/git clone --bare --template= -- {} \"$6\"\nfi\nexec /usr/bin/git \"$@\"",
                quote(source.to_str().unwrap())
            ),
        );
        // Execute the SSH command locally against an isolated mock Pod filesystem.
        stub_program(
            dir.path(),
            "ssh",
            &format!(
                "exec python3 -c {} \"$@\"",
                quote(&format!(
                    "import os,subprocess,sys\ncommand=sys.argv[-1].replace('/home/gpu', {})\nenv=os.environ.copy()\nenv['PATH']='/usr/bin:/bin'\nsys.exit(subprocess.call(['bash','-c',command],env=env))",
                    serde_json::to_string(pod_home.to_str().unwrap()).unwrap()
                ))
            ),
        );
        stub_program(
            dir.path(),
            "rsync",
            r#"exec python3 -c 'import os,shutil,sys; source,dest=sys.argv[-2:]; shutil.copy2(source,dest.split(":",1)[1].replace("/home/gpu",os.path.join(os.environ["HOME"],"pod-home")))' "$@""#,
        );
        let output = fixture_cli(
            dir.path(),
            &server,
            &["clone", "git@example.invalid:team/my-repo.git"],
        )
        .await;
        assert!(output.status.success(), "{output:?}");
        let checkout = pod_home.join("my-repo");
        let output = std::process::Command::new("/usr/bin/git")
            .arg("-C")
            .arg(&checkout)
            .args(["remote", "get-url", "origin"])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "git@example.invalid:team/my-repo.git"
        );
        assert!(dir.path().join("authenticated").exists());
        assert!(!pod_home.join(".git-credentials").exists());
        if populated {
            assert_eq!(
                fs::read_to_string(checkout.join("README.md")).unwrap(),
                "fixture repository\n"
            );
            let refs = std::process::Command::new("/usr/bin/git")
                .arg("-C")
                .arg(&checkout)
                .args(["show-ref"])
                .output()
                .unwrap();
            let refs = String::from_utf8_lossy(&refs.stdout);
            assert!(refs.contains("refs/remotes/origin/feature"));
            assert!(refs.contains("refs/tags/v1"));
        }
        let output = fixture_cli(
            dir.path(),
            &server,
            &["clone", "git@example.invalid:team/my-repo.git"],
        )
        .await;
        assert!(!output.status.success());
        assert_eq!(
            std::process::Command::new("/usr/bin/git")
                .arg("-C")
                .arg(&checkout)
                .args(["rev-parse", "--is-inside-work-tree"])
                .output()
                .unwrap()
                .stdout,
            b"true\n"
        );
    }
}

#[tokio::test]
async fn deploy_reuses_the_single_selected_pod_and_keeps_model_presets() {
    let server = server(|r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/pods?includeClusterPods=true") => ok(json!({"pods":[{"id":"p","status":"RUNNING","dataCenterId":null,"ssh":{"direct":null},"gpu":{"memory":31.5}}]})),
        ("GET", "/pods/p") => ok(running_pod()),
        ("GET", "/health") => ok(json!({"status":"ok"})),
        ("GET", "/v1/models") => ok(json!({"data":[{"id":"qwen3.8-27b"}]})),
        _ => panic!(
            "deploy must not create another Pod: {} {}",
            r.method, r.path
        ),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    selected_fixture(dir.path());
    let mut app = App::load(&dir.path().join("profile")).unwrap();
    app.config.volume = "v".into();
    app.config.local_port = reqwest::Url::parse(&server.url)
        .unwrap()
        .port()
        .unwrap()
        .into();
    app.state.tunnel_port = app.config.local_port;
    app.save_config().unwrap();
    app.save_state().unwrap();
    stub_program(
        dir.path(),
        "ssh",
        r#"
printf '%s\n' "$@" >> "$FASTGPU_TEST_CAPTURE"
for arg do case "$arg" in *--version*) echo 'fastgpu version 0.6.0'; exit 0;; *ready*) echo qwen3.8-27b; exit 0;; esac; done
cat >/dev/null
"#,
    );
    let output = fixture_cli(dir.path(), &server, &["deploy", MODEL_ALIAS]).await;
    assert!(output.status.success(), "{output:?}");
    let captured = fs::read_to_string(dir.path().join("arguments")).unwrap();
    assert!(captured.contains("deploy"));
    assert!(captured.contains("--wait"));
    assert!(captured.contains("ready"));
    assert!(captured.contains("-O\ncheck"));
    fs::write(dir.path().join("arguments"), "").unwrap();
    let output = fixture_cli(dir.path(), &server, &["deploy", "--reconnect"]).await;
    assert!(output.status.success(), "{output:?}");
    let captured = fs::read_to_string(dir.path().join("arguments")).unwrap();
    assert!(captured.contains("ready"));
    assert!(!captured.contains("deploy"));
    assert_eq!(App::load(&app.dir).unwrap().state.pod_id, "p");
}

#[tokio::test]
async fn deploy_refuses_foreign_or_multiple_pods() {
    for pods in [json!([{"id":"other"}]), json!([{"id":"p"},{"id":"other"}])] {
        let server = server(move |r| {
            assert_eq!(r.method, "GET");
            assert_eq!(r.path, "/pods?includeClusterPods=true");
            ok(json!({"pods":pods}))
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), &server);
        app.state.pod_id = "p".into();
        assert!(
            dispatch(&mut app, &["deploy"])
                .await
                .unwrap_err()
                .to_string()
                .contains("single Pod")
        );
    }
}

#[tokio::test]
async fn creation_errors_redact_pod_environment_values() {
    let server = server(|_| {
        response(
            422,
            json!({"detail":"invalid value beginning with private-env"}),
        )
    })
    .await;
    let error = api(&server)
        .request(
            Method::POST,
            "/pods",
            Some(&json!({"env":{"TOKEN":"private-env-value"}})),
        )
        .await
        .unwrap_err();
    assert!(is_status(&error, 422));
    assert!(!error.to_string().contains("private-env"));
}

#[tokio::test]
async fn volume_workflow_creates_selects_and_deletes_only_with_confirmation() {
    let mut created = false;
    let mut attached = true;
    let server = server(move |r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/network-volumes") => {
            ok(json!({"networkVolumes": if created {vec![volume()]} else {vec![]}}))
        }
        ("POST", "/network-volumes") => {
            assert_eq!(
                r.body,
                json!({"name":"model-cache","size":100,"type":"STANDARD","dataCenter":"EU-RO-1"})
            );
            created = true;
            ok(volume())
        }
        ("GET", "/pods?includeClusterPods=true") => {
            let pods = if attached {
                vec![running_pod()]
            } else {
                vec![]
            };
            attached = false;
            ok(json!({"pods":pods}))
        }
        ("DELETE", "/network-volumes/v") => {
            assert!(!attached && created);
            created = false;
            response(204, Value::Null)
        }
        _ => panic!("unexpected volume request"),
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path(), &server);
    app.config.volume.clear();
    fixture_keys(&app);
    let error = dispatch(&mut app, &["init"]).await.unwrap_err();
    assert!(error.to_string().contains("fastgpu volume create"));
    dispatch(
        &mut app,
        &["volume", "create", "model-cache", "--size", "100"],
    )
    .await
    .unwrap();
    dispatch(&mut app, &["volume", "list"]).await.unwrap();
    dispatch(&mut app, &["init", "--volume", "model-cache"])
        .await
        .unwrap();
    assert_eq!(App::load(dir.path()).unwrap().config.volume, "v");
    for id in ["wrong", "v"] {
        assert!(
            dispatch(
                &mut app,
                &["volume", "delete", "model-cache", "--confirm", id]
            )
            .await
            .is_err()
        );
    }
    dispatch(
        &mut app,
        &["volume", "delete", "model-cache", "--confirm", "v"],
    )
    .await
    .unwrap();
    assert!(App::load(dir.path()).unwrap().config.volume.is_empty());
}

#[tokio::test]
async fn down_defaults_to_only_the_managed_id_even_with_other_pods() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let deleted = calls.clone();
    let server = server(move |r| match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/pods?includeClusterPods=true") => ok(json!({"pods":[
            {"id":"p","status":"EXITED"},{"id":"foreign","name":"gpu-similar","status":"RUNNING"}]})),
        ("DELETE", path) => {
            deleted.lock().unwrap().push(path.to_string());
            response(204, Value::Null)
        }
        ("GET", "/pods/p") => response(404, Value::Null),
        _ => panic!("unexpected request"),
    }).await;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app(dir.path(), &server);
    dispatch(&mut app, &["down"]).await.unwrap();
    app.state.pod_id = "foreign".into();
    dispatch(&mut app, &["down"]).await.unwrap();
    assert!(calls.lock().unwrap().is_empty());
    app.state.pod_id = "p".into();
    app.state.managed = true;
    dispatch(&mut app, &["down"]).await.unwrap();
    assert_eq!(*calls.lock().unwrap(), ["/pods/p"]);
    assert!(app.state.pod_id.is_empty());
}

#[tokio::test]
async fn run_syncs_real_changes_and_excludes_private_and_ignored_trees() {
    let server = server(|r| {
        assert_eq!(r.method, "GET");
        assert_eq!(r.path, "/pods/p");
        ok(running_pod())
    })
    .await;
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    selected_fixture(dir);
    let root = dir.join("my project");
    let sub = root.join("nested");
    fs::create_dir_all(&sub).unwrap();
    assert!(
        std::process::Command::new("git")
            .current_dir(&root)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    fs::write(root.join(".gitignore"), "private/\nlocal.env\n").unwrap();
    fs::write(root.join(".fastgpuignore"), "# test\nartifacts/\n").unwrap();
    for file in [
        "nested/.ssh/key",
        ".aws/credentials",
        ".git-credentials",
        "pod.env",
        ".env.local",
        "id_ed25519",
        ".npmrc",
        "private/token",
        "local.env",
        "artifacts/out",
    ] {
        fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        fs::write(root.join(file), "fixture").unwrap();
    }
    stub_program(
        dir,
        "ssh",
        r#"exec python3 -c 'import os,subprocess,sys
cmd = sys.argv[-1].replace("/home/gpu",os.environ["HOME"]+"/pod")
sys.exit(subprocess.call(["bash","-c",cmd]))' "$@""#,
    );
    stub_program(
        dir,
        "rsync",
        r#"exec python3 -c 'import os,sys
args=sys.argv[1:]
args[-1]=args[-1].replace("gpu-p:/home/gpu",os.environ["HOME"]+"/pod")
os.execv("/usr/bin/rsync", ["rsync"]+args)' "$@""#,
    );
    for value in ["first", "later"] {
        fs::write(sub.join("code.txt"), value).unwrap();
        let out = fixture_at(
            dir,
            &sub,
            &server,
            &[
                "run",
                "--",
                "sh",
                "-c",
                "cat code.txt; printf '%s' \"$1\"; exit 37",
                "test",
                "literal $(false)",
            ],
        )
        .await;
        assert_eq!(out.status.code(), Some(37), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stdout).contains(&format!("{value}literal $(false)")));
    }
    let mut runs = fs::read_dir(dir.join("pod/runs")).unwrap();
    let project = runs.next().unwrap().unwrap().path();
    assert!(runs.next().is_none());
    for name in [
        ".git",
        "nested/.ssh",
        ".aws",
        ".git-credentials",
        "pod.env",
        ".env.local",
        "id_ed25519",
        ".npmrc",
        "private",
        "local.env",
        "artifacts",
    ] {
        assert!(!project.join(name).exists(), "{name}");
    }
}

#[tokio::test]
async fn deploy_rejects_bad_ports_before_contacting_runpod() {
    let dir = tempfile::tempdir().unwrap();
    let server = server(|_| panic!("preflight must not call RunPod")).await;
    let mut app = app(dir.path(), &server);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let used = listener.local_addr().unwrap().port().to_string();
    for port in ["0", "65536", &used] {
        let err = dispatch(&mut app, &["deploy", "--local-port", port])
            .await
            .unwrap_err();
        assert!(err.to_string().contains("port"));
    }
    assert!(app.state.pending_name.is_empty());
}

#[tokio::test]
async fn qwen4_checks_vram_before_creating_or_deploying() {
    for existing in [false, true] {
        let server = server(move |r| {
            assert_eq!(r.method, "GET");
            match r.path.as_str() {
                "/pods?includeClusterPods=true" if existing => ok(json!({"pods":[running_pod()]})),
                "/pods?includeClusterPods=true" => ok(json!({"pods":[]})),
                "/pods/p" if existing => ok(running_pod()),
                "/network-volumes/v" => ok(volume()),
                path if path.starts_with("/catalog/gpus?") => ok(catalog()),
                _ => panic!("unexpected request"),
            }
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        let mut app = app(dir.path(), &server);
        if existing {
            app.state.pod_id = "p".into();
            app.state.managed = true;
        }
        let error = dispatch(&mut app, &["deploy", "qwen4-35b-a3b", "--min-vram", "16"])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("48 GB"), "{error}");
    }
}

#[test]
fn compute_estimate_uses_last_start_and_only_running_time() {
    let mut pod = Pod {
        status: "RUNNING".into(),
        started_at: Some("1970-01-01T01:00:00+01:00".into()),
        cost: 1.5,
        ..Pod::default()
    };
    assert_eq!(crate::status::runtime(&pod, 1800), Some((1800, 0.75)));
    pod.status = "EXITED".into();
    assert_eq!(crate::status::runtime(&pod, 1800), None);
}
