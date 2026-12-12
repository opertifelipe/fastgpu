use crate::{
    api::{Api, ApiError, Gpu, Pod, Volume, eligible, escape, is_status, no_capacity, size_offers},
    config::{App, DATA_DIR, State, print_json, random_name},
};
use anyhow::{Context, Result, bail};
use reqwest::Method;
use serde_json::json;
use std::{fs, time::Duration};

pub fn capacity_rejected(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<ApiError>()
        .is_some_and(|e| e.status == 400 && no_capacity(&e.detail))
}

impl App {
    async fn offers(&self, api: &Api, volume: &Volume, size: &str) -> Result<Vec<Gpu>> {
        let value = api.request(Method::GET, &format!("/catalog/gpus?include=AVAILABILITY&product=POD&count=1&cloud=SECURE&minCudaVersion={}", escape(&self.config.min_cuda)), None).await?;
        let offers = size_offers(
            eligible(
                serde_json::from_value(value["gpus"].clone())?,
                &volume.data_center,
                self.config.min_vram_gb,
                self.config.max_price,
            ),
            size,
        )?;
        if offers.is_empty() {
            return Err(crate::output::failure("CAPACITY_UNAVAILABLE", 8, format!(
                "no compatible {size} On-Demand NVIDIA GPU available in {} within the price range and configured price cap (VRAM >= {} GB, CUDA >= {})",
                volume.data_center, self.config.min_vram_gb, self.config.min_cuda
            )).into());
        }
        Ok(offers)
    }

    async fn await_ready(&self, api: &Api, id: &str) -> Result<Pod> {
        tokio::time::timeout(Duration::from_secs(25 * 60), async {
            let mut last = String::new();
            loop {
                let pod = api.pod(id).await?;
                if pod.status != last {
                    eprintln!("Pod {id}: {}", pod.status);
                    last.clone_from(&pod.status);
                }
                if ["EXITED", "ERROR", "TERMINATED"].contains(&pod.status.as_str()) {
                    bail!("Pod {id} entered {} during startup", pod.status);
                }
                if pod.status == "RUNNING"
                    && pod.ssh.direct.is_some()
                    && self
                        .remote_output(&pod, &["test", "-f", "/run/gpu/ready"])
                        .await
                        .is_ok()
                {
                    return Ok(pod);
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        })
        .await
        .with_context(|| {
            format!("Pod {id} not ready; check fastgpu status or terminate with fastgpu down")
        })?
    }

    pub async fn up(&mut self, size: &str, dry: bool) -> Result<Pod> {
        let api = self.client()?;
        let pods = api.pods().await?;
        if let Some(pod) = pods.iter().find(|p| p.status != "TERMINATED") {
            return Err(crate::output::failure("CONFLICT", 6, format!(
                "a Pod is already active: {} ({}). Inspect fastgpu status before creating another", pod.id, pod.status
            )).into());
        }
        if !self.state.pending_name.is_empty() {
            return Err(crate::output::failure("CONFLICT", 6, "previous Pod creation has an uncertain outcome; inspect fastgpu status and run fastgpu down before retrying").into());
        }
        let config = &self.config;
        if config.container_disk_gb < 20
            || config.context_tokens < 512
            || config.min_vram_gb < 1
            || config.min_ram_gb < 1
            || config.image.is_empty()
            || !config.max_price.is_finite()
            || config.max_price < 0.0
        {
            bail!("invalid configuration: check fastgpu config");
        }
        let mut env = self.environment()?;
        if config.volume.is_empty() {
            bail!("run fastgpu init to select a Network Volume before creating a Pod");
        }
        let volume: Volume = api.get(&format!("/network-volumes/{}", escape(&config.volume))).await
            .context("check fastgpu volume list and select an existing volume with fastgpu init --volume ID")?;
        if volume.id != config.volume || volume.data_center.is_empty() {
            bail!("RunPod returned an invalid Network Volume");
        }
        let offers = self.offers(&api, &volume, size).await?;
        eprintln!(
            "Size {size}; GPU {}, {} GB VRAM; container disk {} GB; On-Demand list price ${:.3}/h + disk",
            offers[0].name, offers[0].memory, config.container_disk_gb, offers[0].price.secure
        );
        if dry {
            print_json(
                &json!({"size":size,"volume":volume,"offers":offers,"image":config.image,"disk_gb":config.container_disk_gb,"min_ram_gb":config.min_ram_gb}),
            )?;
            return Ok(Pod::default());
        }
        crate::process::run(
            tokio::process::Command::new("ssh")
                .arg("-V")
                .stderr(std::process::Stdio::null()),
            None,
            true,
            false,
        )
        .await
        .context("OpenSSH is required before creating a Pod")?;
        self.ensure_key().await?;
        let public_key = fs::read_to_string(format!("{}.pub", config.ssh_key))?;
        self.state = State {
            pending_name: random_name(),
            managed: true,
            ..State::default()
        };
        self.save_state()?;
        env.insert("PUBLIC_KEY".into(), public_key.trim().into());
        env.insert("GPU_WORKSPACE_ID".into(), self.state.pending_name.clone());
        let mut body = json!({"name":self.state.pending_name,"image":config.image,"cloud":"SECURE","disk":config.container_disk_gb,"ports":["22/tcp"],"env":env,"dataCenterIds":[volume.data_center],"mounts":{"network":[{"volumeId":volume.id,"path":DATA_DIR}]}});
        if !config.registry.is_empty() {
            body["registry"] = json!(config.registry);
        }
        let started = tokio::time::Instant::now();
        let mut created = None;
        for (i, offer) in offers.iter().enumerate() {
            body["gpu"] = json!({"id":offer.id,"count":1,"minRamPerGpu":config.min_ram_gb,"minVcpuCountPerGpu":4,"minCudaVersion":config.min_cuda});
            match api.request(Method::POST, "/pods", Some(&body)).await {
                Ok(value) => {
                    created = Some(serde_json::from_value::<Pod>(value)?);
                    break;
                }
                Err(e) => {
                    if capacity_rejected(&e) && i + 1 < offers.len() {
                        eprintln!("Capacity exhausted; trying {}", offers[i + 1].name);
                        continue;
                    }
                    if [400, 401, 403, 422].iter().any(|s| is_status(&e, *s)) {
                        self.state = State::default();
                        let _ = self.save_state();
                    }
                    return Err(e).with_context(|| {
                        format!(
                            "creation (operation {})",
                            body["name"].as_str().unwrap_or("")
                        )
                    });
                }
            }
        }
        let pod = created.context("creation returned no Pod")?;
        if pod.id.is_empty() {
            bail!(
                "creation response has no ID; inspect fastgpu status and run fastgpu down before retrying"
            );
        }
        self.state.pod_id.clone_from(&pod.id);
        self.state.pending_name.clear();
        self.save_state()
            .with_context(|| format!("Pod {} created but saving local state failed", pod.id))?;
        eprintln!(
            "Created {}; actual compute cost ${:.3}/h. To terminate it: fastgpu down",
            pod.id, pod.cost
        );
        if config.max_price > 0.0 && pod.cost > config.max_price {
            api.request(Method::DELETE, &format!("/pods/{}", escape(&pod.id)), None)
                .await
                .context("cost exceeds the limit and termination failed")?;
            self.state = State::default();
            let _ = self.save_state();
            bail!("actual cost exceeds --max-price; Pod terminated");
        }
        let allocated = started.elapsed();
        let pod = self.await_ready(&api, &pod.id).await?;
        eprintln!(
            "Pod allocated in {:.1}s · SSH ready after {:.1}s total",
            allocated.as_secs_f32(),
            started.elapsed().as_secs_f32()
        );
        Ok(pod)
    }

    pub async fn down(&mut self, all: bool) -> Result<()> {
        let api = self.client()?;
        let mut pods: Vec<_> = api
            .pods()
            .await?
            .into_iter()
            .filter(|p| p.status != "TERMINATED")
            .collect();
        if !all {
            if !self.state.pending_name.is_empty()
                && pods.iter().any(|p| p.name == self.state.pending_name)
            {
                bail!(
                    "creation is uncertain. Check fastgpu status and resolve the matching Pod in RunPod before retrying. No Pod was deleted"
                );
            }
            pods.retain(|p| {
                self.state.managed && !self.state.pod_id.is_empty() && p.id == self.state.pod_id
            });
        }
        let mut errors = Vec::new();
        let mut terminated = Vec::new();
        // Request every deletion even if another Pod cannot be terminated.
        for pod in &pods {
            self.close_tunnel(pod).await;
            eprintln!(
                "Terminating Pod {}; its container disk will be deleted",
                pod.id
            );
            match api
                .request(Method::DELETE, &format!("/pods/{}", escape(&pod.id)), None)
                .await
            {
                Ok(_) => terminated.push(pod.id.clone()),
                Err(e) if is_status(&e, 404) => terminated.push(pod.id.clone()),
                Err(e) => errors.push(format!("{}: {e}", pod.id)),
            }
        }
        if !self.state.pod_id.is_empty() && !pods.iter().any(|p| p.id == self.state.pod_id) {
            self.close_tunnel(&Pod {
                id: self.state.pod_id.clone(),
                ..Pod::default()
            })
            .await;
        }
        for id in &terminated {
            let result = tokio::time::timeout(Duration::from_secs(120), async {
                loop {
                    match api.pod(id).await {
                        Ok(p) if p.status == "TERMINATED" => return Ok(()),
                        Err(e) if is_status(&e, 404) => return Ok(()),
                        Err(e) => return Err(e),
                        _ => tokio::time::sleep(Duration::from_secs(2)).await,
                    }
                }
            })
            .await;
            match result {
                Ok(Ok(())) => {}
                Ok(Err(e)) => errors.push(format!("{id}: {e}")),
                Err(_) => errors.push(format!("{id}: timed out waiting for termination")),
            }
        }
        if !errors.is_empty() {
            bail!(
                "could not terminate requested Pods: {}. Inspect fastgpu status before retrying",
                errors.join("; ")
            );
        }
        self.state = State::default();
        self.save_state()?;
        crate::output::outputln!(
            "Terminated {} Pod(s). Network Volumes are retained.",
            terminated.len()
        );
        print_json(&json!({"terminated_pod_ids":terminated}))
    }
}
