use crate::{
    config::{REMOTE_HOME, atomic_json, lock_file},
    models::{DEPLOY_FILE, MODEL_DIR, preset},
    process,
    ssh::{clean_path, remote_path},
    worker::{
        Deployment, Verification, hash_file, modified, prepare_model, supervisor, verify_model,
    },
};
use anyhow::{Context, Result, bail};
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::process::Command;

pub fn default_model_name(target: &str) -> String {
    let base = Path::new(target)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let name = base.strip_suffix(".gguf").unwrap_or(&base).to_lowercase();
    let replaced = Regex::new(r"[^a-zA-Z0-9._-]+")
        .unwrap()
        .replace_all(&name, "-");
    let result: String = replaced
        .trim_matches(['.', '-', '_'])
        .chars()
        .take(96)
        .collect();
    if result.is_empty() {
        "model".into()
    } else {
        result
    }
}
pub fn model_path(s: &str) -> Result<String> {
    if !Path::new(s).is_absolute() {
        return remote_path(s);
    }
    if s.contains(['\0', '\r', '\n']) {
        bail!("invalid path");
    }
    let path = clean_path(Path::new(s));
    if path.starts_with(REMOTE_HOME) {
        return Ok(path.to_string_lossy().into());
    }
    bail!("use a model path under /home/gpu/")
}
pub fn validate_deployment(d: &Deployment) -> Result<()> {
    if d.engine != "llama.cpp" {
        bail!("only llama.cpp is supported");
    }
    if !Regex::new(r"^[a-zA-Z0-9][a-zA-Z0-9._-]{0,95}$")?.is_match(&d.model) {
        bail!("invalid model name: use letters, numbers, dots, hyphens, or underscores");
    }
    if !(512..=262144).contains(&d.context) {
        bail!("allowed context size: 512..262144 tokens");
    }
    if preset(&d.target).is_some() {
        if d.context < 131072 {
            bail!("coding presets require at least 131072 context tokens");
        }
    } else if d.target.contains(['\0', '\r', '\n'])
        || !d.target.to_ascii_lowercase().ends_with(".gguf")
    {
        bail!("expected a preset alias or remote .gguf file");
    }
    let reserved = [
        "--host",
        "--port",
        "--model",
        "--alias",
        "--served-model-name",
        "--ctx-size",
        "--parallel",
        "--max-model-len",
        "--tokenizer",
        "--config",
        "--api-key",
        "--ssl",
        "--rpc",
        "--download-dir",
        "--daemon",
        "--help",
        "--version",
    ];
    for arg in &d.args {
        if arg.contains('\0') {
            bail!("invalid argument");
        }
        if arg.starts_with('-') && !arg.starts_with("--") && arg.parse::<f64>().is_err() {
            bail!("use long options with --arg: {arg}");
        }
        let flag = arg.split('=').next().unwrap_or("").replace('_', "-");
        if flag.starts_with("--ssl-")
            || (flag.starts_with("--") && reserved.iter().any(|r| r.starts_with(&flag)))
        {
            bail!("option reserved for the CLI: {flag}");
        }
    }
    Ok(())
}
pub fn contained_path(root: &Path, name: &Path) -> Result<PathBuf> {
    let base = root.canonicalize()?;
    let path = name.canonicalize()?;
    if !path.starts_with(&base) {
        bail!("{} is outside the selected directory", name.display());
    }
    Ok(path)
}
pub fn gguf_fingerprint(path: &Path, cache_dir: &Path) -> Result<String> {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    let split = Regex::new(r"^(.*)-(\d{5})-of-(\d{5})\.gguf$")?;
    let Some(parts) = split.captures(name) else {
        return gguf_file_fingerprint(path, cache_dir);
    };
    let count: usize = parts[3].parse()?;
    if &parts[2] != "00001" || count == 0 {
        bail!("deploy a split GGUF using its first part (-00001-of-xxxxx.gguf)");
    }
    let directory = path.parent().context("missing GGUF directory")?;
    let mut hash = Sha256::new();
    for index in 1..=count {
        let file = directory.join(format!("{}-{index:05}-of-{count:05}.gguf", &parts[1]));
        let file = contained_path(directory, &file)?;
        hash.update(gguf_file_fingerprint(&file, cache_dir)?);
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn gguf_file_fingerprint(path: &Path, cache_dir: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() < 24 {
        bail!("invalid GGUF file");
    }
    let mut magic = [0; 4];
    file.read_exact(&mut magic)?;
    if &magic != b"GGUF" {
        bail!("file does not contain a GGUF header");
    }
    let key = format!("{:x}", Sha256::digest(path.as_os_str().as_encoded_bytes()));
    let cache = cache_dir.join(format!("{key}.json"));
    let known: Verification = fs::read(&cache)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if known.size == metadata.len()
        && known.modified == modified(&metadata)
        && known.sha256.len() == 64
    {
        return Ok(known.sha256);
    }
    file.seek(SeekFrom::Start(0))?;
    let hash = hash_file(&mut file)?;
    let after = file.metadata()?;
    if after.len() != metadata.len() || modified(&after) != modified(&metadata) {
        bail!("model changed during verification: finish saving before deployment");
    }
    atomic_json(
        &cache,
        &Verification {
            size: metadata.len(),
            modified: modified(&metadata),
            sha256: hash.clone(),
        },
    )?;
    Ok(hash)
}
pub fn deployment_fingerprint(d: &Deployment) -> Result<String> {
    if let Some(model) = preset(&d.target) {
        let mut hash = Sha256::new();
        for part in model.files {
            let path = Path::new(MODEL_DIR).join(&part.file);
            contained_path(Path::new(MODEL_DIR), &path)?;
            // Reuse the download verification for each shard, including on restarts.
            verify_model(&path, &part)?;
            hash.update(part.sha256);
        }
        return Ok(format!("{:x}", hash.finalize()));
    }
    let file = contained_path(Path::new(REMOTE_HOME), Path::new(&d.target))?;
    gguf_fingerprint(&file, &Path::new(MODEL_DIR).join(".checks"))
}

pub fn engine_command(d: &Deployment) -> (&'static str, Vec<String>) {
    let model = preset(&d.target);
    let path = match &model {
        Some(m) => format!("{MODEL_DIR}/{}", m.files[0].file),
        None => d.target.clone(),
    };
    let context = d.context.to_string();
    let mut args = vec![
        "--model",
        &path,
        "--alias",
        &d.model,
        "--host",
        "127.0.0.1",
        "--port",
        "8080",
        "--ctx-size",
        &context,
        "--parallel",
        "1",
        "--n-gpu-layers",
        "all",
        "--fit",
        "off",
        "--jinja",
        "--no-mmproj",
    ];
    if model.is_some() {
        args.extend([
            "--flash-attn",
            "on",
            "--cache-type-k",
            "q8_0",
            "--cache-type-v",
            "q8_0",
        ]);
    }
    let mut args: Vec<_> = args.into_iter().map(str::to_string).collect();
    args.extend(d.args.clone());
    ("llama-server", args)
}
async fn get(base: &str, path: &str) -> Result<Value> {
    let response = reqwest::Client::new()
        .get(format!("{base}{path}"))
        .timeout(Duration::from_secs(5))
        .send()
        .await?;
    if response.status().as_u16() != 200 {
        bail!("engine not ready: HTTP {}", response.status().as_u16());
    }
    // A health endpoint may return plain text, while catalogs must contain JSON.
    if path == "/health" {
        return Ok(Value::Null);
    }
    Ok(response.json().await?)
}
pub async fn ready_model(base: &str, model: &str) -> Result<Option<i64>> {
    get(base, "/health").await?;
    let value = get(base, "/v1/models").await?;
    let item = value["data"]
        .as_array()
        .and_then(|models| models.iter().find(|m| m["id"] == model))
        .with_context(|| format!("model {model} not ready"))?;
    Ok(item["meta"]["n_ctx"].as_i64())
}
pub fn check_context(d: &Deployment, actual: Option<i64>) -> Result<()> {
    if preset(&d.target).is_some() {
        let tokens = actual.context("could not verify the active llama.cpp context")?;
        if tokens < d.context {
            bail!(
                "llama.cpp reported only {tokens} tokens, requested {}",
                d.context
            );
        }
    }
    Ok(())
}
pub async fn worker_deploy(mut wanted: Deployment) -> Result<()> {
    let _lock = lock_file(
        &Path::new(DEPLOY_FILE).with_file_name("lock"),
        "another fastgpu operation is modifying this profile",
    )?;
    validate_deployment(&wanted)?;
    if preset(&wanted.target).is_some() {
        prepare_model(&wanted.target).await?;
    } else {
        wanted.target = contained_path(Path::new(REMOTE_HOME), Path::new(&wanted.target))?
            .to_string_lossy()
            .into();
    }
    wanted.sha256 = deployment_fingerprint(&wanted)?;
    let previous: Deployment = fs::read(DEPLOY_FILE)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if previous == wanted
        && let Ok(actual) = ready_model("http://127.0.0.1:8080", &wanted.model).await
        && check_context(&wanted, actual).is_ok()
    {
        crate::output::outputln!("Model already ready");
        return Ok(());
    }
    let _ = process::run(
        Command::new("supervisorctl")
            .args([
                "-c",
                "/etc/supervisor/supervisord.conf",
                "stop",
                "inference",
            ])
            .stderr(Stdio::null()),
        None,
        true,
        false,
    )
    .await;
    atomic_json(Path::new(DEPLOY_FILE), &wanted)?;
    supervisor("start").await
}
pub async fn worker_ready(wait: bool) -> Result<()> {
    let d: Deployment = serde_json::from_slice(&fs::read(DEPLOY_FILE)?)?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20 * 60);
    loop {
        match ready_model("http://127.0.0.1:8080", &d.model).await {
            Ok(actual) => {
                check_context(&d, actual)?;
                crate::output::outputln!("{}", d.model);
                return Ok(());
            }
            Err(error) if !wait || tokio::time::Instant::now() >= deadline => return Err(error),
            Err(_) => tokio::time::sleep(Duration::from_secs(2)).await,
        }
    }
}
