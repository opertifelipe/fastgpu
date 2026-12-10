use crate::{
    api::Pod,
    config::{App, REMOTE_HOME, random_name},
    process,
    ssh::{quote, remote_path},
};
use anyhow::{Context, Result, bail};
use tokio::process::Command;

pub fn repository_name(url: &str) -> Result<String> {
    if url.contains(char::is_control) || url.contains([' ', '\\']) {
        bail!("invalid Git URL");
    }
    let path = if url.contains("://") {
        let parsed = reqwest::Url::parse(url).context("invalid Git URL")?;
        if !["https", "ssh"].contains(&parsed.scheme())
            || parsed.host_str().is_none()
            || parsed.password().is_some()
            || (parsed.scheme() == "https" && !parsed.username().is_empty())
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            bail!("use an HTTPS or SSH Git URL without embedded credentials, query, or fragment");
        }
        parsed.path().to_string()
    } else {
        let (host, path) = url.split_once(':').context("use an HTTPS or SSH Git URL")?;
        if path.starts_with(':')
            || !regex::Regex::new(r"^([A-Za-z0-9._-]+@)?[A-Za-z0-9][A-Za-z0-9.-]*$")?.is_match(host)
        {
            bail!("invalid SSH Git URL");
        }
        path.to_string()
    };
    let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let name = name.strip_suffix(".git").unwrap_or(name);
    if !regex::Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9._-]*$")?.is_match(name) {
        bail!(
            "repository name must start with a letter, digit, or underscore and contain only letters, digits, dots, underscores, or hyphens"
        );
    }
    Ok(name.into())
}

impl App {
    pub async fn clone_repository(&self, pod: &Pod, url: &str) -> Result<()> {
        let name = repository_name(url)?;
        let destination = remote_path(&name)?;
        self.remote_output(
            pod,
            &[
                "bash",
                "-lc",
                &format!(
                    "test ! -e {} && test ! -L {}",
                    quote(&destination),
                    quote(&destination)
                ),
            ],
        )
        .await
        .context("repository destination already exists or could not be checked")?;
        // Authenticate through local Git, including SSH configuration and credential helpers.
        let local = tempfile::tempdir()?;
        let mirror = local.path().join("repository.git");
        let bundle = local.path().join("repository.bundle");
        let mut git = Command::new("git");
        git.args(["clone", "--bare", "--template=", "--", url])
            .arg(&mirror);
        if crate::output::enabled() {
            git.env("GIT_TERMINAL_PROMPT", "0");
        }
        process::run(&mut git, None, false, !crate::output::enabled()).await?;
        // A bundle carries only Git objects and refs, never local configuration or hooks.
        let head = std::fs::read_to_string(mirror.join("HEAD"))?;
        let branch = head.trim_end().strip_prefix("ref: refs/heads/");
        let mut refs = Command::new("git");
        refs.arg("-C")
            .arg(&mirror)
            .args(["for-each-ref", "--count=1", "--format=%(refname)"]);
        let empty =
            process::run(&mut refs, None, true, false).await?.is_empty() && branch.is_some();
        let scratch = format!("{REMOTE_HOME}/.fastgpu-clone-{}", random_name());
        let checkout = quote(&format!("{scratch}/checkout"));
        let clone = if empty {
            // Git cannot create an empty bundle. Preserve the unborn branch and hash format.
            let mut format = Command::new("git");
            format
                .arg("-C")
                .arg(&mirror)
                .args(["rev-parse", "--show-object-format"]);
            let format = process::run(&mut format, None, true, false).await?;
            format!(
                "git init --object-format={} -b {} -- {checkout} && git -C {checkout} remote add origin {}",
                quote(format.trim()),
                quote(branch.context("missing default branch")?),
                quote(url)
            )
        } else {
            let mut create = Command::new("git");
            create
                .arg("-C")
                .arg(&mirror)
                .args(["bundle", "create"])
                .arg(&bundle)
                .arg("--all");
            process::run(&mut create, None, false, false).await?;
            let selected = branch
                .map(|b| format!("--branch {}", quote(b)))
                .unwrap_or_default();
            format!(
                "git clone {selected} -- {} {checkout} && git -C {checkout} remote set-url origin {}",
                quote(&format!("{scratch}/repository.bundle")),
                quote(url)
            )
        };
        self.remote_output(pod, &["mkdir", "-m", "700", "--", &scratch])
            .await?;
        let result = async {
            if !empty {
                self.transfer(
                    pod,
                    bundle.to_str().context("invalid temporary path")?,
                    &scratch,
                    true,
                )
                .await?;
            }
            let script = format!(
                "set -eu; {clone}; mv -nT -- {checkout} {}; test ! -e {checkout}",
                quote(&destination)
            );
            self.remote(pod, &["bash", "-lc", &script], None, false, false, false)
                .await?;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let _ = self
            .remote_output(pod, &["rm", "-rf", "--", &scratch])
            .await;
        result?;
        crate::output::outputln!(
            "Cloned to {destination}. Open with fastgpu shell {name} or fastgpu code {name}."
        );
        Ok(())
    }
}
