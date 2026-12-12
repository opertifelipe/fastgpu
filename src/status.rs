use crate::{
    api::Pod,
    config::{App, DATA_DIR, print_json},
    engines::ready_model,
    process,
};
use anyhow::Result;
use serde_json::json;
use std::{
    process::Stdio,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{process::Command, time::timeout};

pub fn runtime(pod: &Pod, now: i64) -> Option<(i64, f64)> {
    if pod.status != "RUNNING" {
        return None;
    }
    let started = OffsetDateTime::parse(pod.started_at.as_deref()?, &Rfc3339).ok()?;
    let elapsed = (now - started.unix_timestamp()).max(0);
    Some((elapsed, pod.cost * elapsed as f64 / 3600.0))
}

impl App {
    pub async fn status(&self) -> Result<()> {
        let api = self.client()?;
        let pods = api.pods().await?;
        if crate::output::enabled() {
            return print_json(&json!({"pods":pods, "local":self.state}));
        }
        if pods.is_empty() {
            println!("No Pods found.");
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
        for pod in &pods {
            let selected = self.state.managed && self.state.pod_id == pod.id;
            let label = if selected { "managed" } else { "other" };
            println!("Pod       {} ({label})", pod.id);
            if !pod.gpu.id.is_empty() {
                println!("GPU       {} · {} GB VRAM", pod.gpu.id, pod.gpu.memory);
            }
            if let Some((secs, cost)) = runtime(pod, now) {
                println!("Status    RUNNING · {}h {}m", secs / 3600, secs / 60 % 60);
                println!(
                    "Compute   ~${cost:.2} since start · ${:.3}/h (excludes storage)",
                    pod.cost
                );
            } else {
                println!("Status    {} · compute rate ${:.3}/h", pod.status, pod.cost);
            }
            println!("Disk      {} GB · disposable", pod.disk);
            for mount in &pod.mounts.network {
                let info = if selected && mount.path == DATA_DIR {
                    api.get::<crate::api::Volume>(&format!(
                        "/network-volumes/{}",
                        crate::api::escape(&mount.volume_id)
                    ))
                    .await
                    .ok()
                    .map(|v| format!("{} · {} GB", v.name, v.size))
                } else {
                    None
                };
                println!(
                    "Volume    {} · {}",
                    info.as_deref().unwrap_or(&mount.volume_id),
                    mount.path
                );
            }
            if selected && pod.status == "RUNNING" {
                self.connectivity(pod).await;
            }
        }
        if !self.state.pending_name.is_empty() {
            println!("Pending   {} · creation uncertain", self.state.pending_name);
        }
        if !self.state.pod_id.is_empty() && !pods.iter().any(|p| p.id == self.state.pod_id) {
            println!(
                "Local     {} is missing from the account list",
                self.state.pod_id
            );
        }
        Ok(())
    }

    async fn connectivity(&self, pod: &Pod) {
        // Use the last known SSH endpoint without writing profile or host key files.
        let mut ssh = Command::new("ssh");
        ssh.arg("-F")
            .arg(self.dir.join("ssh_config"))
            .args([
                "-o",
                "BatchMode=yes",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "UpdateHostKeys=no",
                &format!("gpu-{}", pod.id),
                "test -f /run/gpu/ready && { fastgpu worker ready 2>/dev/null || true; }",
            ])
            .stderr(Stdio::null());
        let Ok(Ok(output)) = timeout(
            Duration::from_secs(5),
            process::run(&mut ssh, None, true, false),
        )
        .await
        else {
            println!("SSH       Unreachable");
            return;
        };
        println!("SSH       Connected");
        let model = output.trim();
        if model.is_empty() {
            println!("Model     No ready service");
            return;
        }
        println!("Model     {model}");
        let port = self.state.tunnel_port;
        let base = format!("http://127.0.0.1:{port}");
        if port != 0
            && self.tunnel_running(&pod.id).await
            && ready_model(&base, model).await.is_ok()
        {
            println!("API       {base}/v1");
        } else {
            println!("API       Disconnected · fastgpu deploy --reconnect");
        }
    }
}
