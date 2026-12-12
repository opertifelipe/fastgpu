use crate::{
    api::Pod,
    config::{App, home, print_json},
    ssh::remote_path,
};
use anyhow::{Context, Result, bail};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::process::Command;

impl App {
    pub async fn sync_project(&self, pod: &Pod) -> Result<String> {
        let cwd = std::env::current_dir()?.canonicalize()?;
        let git = cwd.ancestors().find(|dir| dir.join(".git").exists());
        let root = git.unwrap_or(&cwd);
        if root.parent().is_none() || root == home()?.canonicalize()? || root.starts_with(&self.dir)
        {
            bail!("run fastgpu run from a project directory");
        }
        let name = root
            .file_name()
            .and_then(|v| v.to_str())
            .context("invalid project name")?;
        let digest = format!("{:x}", Sha256::digest(root.as_os_str().as_encoded_bytes()));
        let remote = remote_path(&format!("runs/{name}-{}", &digest[..12]))?;
        let relative = cwd
            .strip_prefix(root)?
            .to_str()
            .context("invalid subdirectory")?;
        let workdir = remote_path(&format!("runs/{name}-{}/{relative}", &digest[..12]))?;
        let ignored = if git.is_some() {
            let output = Command::new("git")
                .current_dir(root)
                .kill_on_drop(true)
                .args([
                    "ls-files",
                    "-z",
                    "--ignored",
                    "--directory",
                    "--others",
                    "--exclude-standard",
                ])
                .output()
                .await
                .context("git is required to sync a Git project")?;
            if !output.status.success() {
                bail!("could not determine Git exclusions");
            }
            // Let rsync traverse directories so private and user exclusions apply
            // to their full subtrees, including files nested under ignored paths.
            let mut filters = Vec::new();
            for path in output.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
                filters.push(b'/');
                let wildcard = path.iter().any(|b| b"*?[".contains(b));
                for &byte in path {
                    if wildcard && b"*?[\\".contains(&byte) {
                        filters.push(b'\\');
                    }
                    filters.push(byte);
                }
                filters.push(0);
            }
            filters
        } else {
            Vec::new()
        };
        if crate::output::enabled() {
            print_json(&json!({"pod_id":pod.id, "directory":workdir}))?;
        } else {
            eprintln!("Syncing project to {remote}");
        }
        let source = format!("{}/", root.to_str().context("invalid project path")?);
        self.rsync(pod, &source, &remote, true, Some(&ignored))
            .await?;
        Ok(workdir)
    }
}
