use crate::{
    api::{Api, Volume, escape, resolve_volume},
    config::{App, print_json},
};
use anyhow::{Context, Result, bail};
use clap::Subcommand;
use reqwest::Method;
use serde_json::json;
use std::io::{self, IsTerminal, Write};

#[derive(Subcommand)]
pub enum VolumeCommand {
    /// List account Network Volumes
    List,
    /// Create a paid Network Volume, then select it with fastgpu init
    Create {
        name: String,
        #[arg(long, value_parser = clap::value_parser!(i64).range(10..=4096))]
        size: i64,
        #[arg(long, default_value = "EU-RO-1")]
        datacenter: String,
        #[arg(long = "type", default_value = "STANDARD", value_parser = ["STANDARD", "HIGH_PERFORMANCE"])]
        tier: String,
    },
    /// Permanently delete a detached volume and its files
    Delete {
        #[arg(value_name = "ID_OR_NAME")]
        selector: String,
        /// Confirm permanent deletion with the exact volume ID
        #[arg(long, value_name = "ID")]
        confirm: String,
    },
}

fn choose(labels: &[String]) -> Result<usize> {
    if crate::output::enabled() || !io::stdin().is_terminal() {
        return Err(crate::output::failure(
            "INVALID_ARGUMENT",
            2,
            "ambiguous selection without a terminal: specify fastgpu init --volume ID",
        )
        .into());
    }
    for (i, label) in labels.iter().enumerate() {
        eprintln!("{}) {label}", i + 1);
    }
    eprint!("Selection: ");
    io::stderr().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let index: usize = line.trim().parse().context("invalid selection")?;
    if index == 0 || index > labels.len() {
        bail!("invalid selection");
    }
    Ok(index - 1)
}
impl App {
    pub async fn select_volume(&self, api: &Api, selector: &str) -> Result<Volume> {
        let volumes = api.volumes().await?;
        if volumes.is_empty() {
            bail!(
                "no Network Volumes found on RunPod; create one with 'fastgpu volume create workspace --size 50', then run 'fastgpu init --volume workspace'"
            );
        }
        let selector = if selector.is_empty() {
            &self.config.volume
        } else {
            selector
        };
        if !selector.is_empty() {
            return resolve_volume(&volumes, selector).context(
                "run 'fastgpu init --volume ID_OR_NAME' to select an existing Network Volume (see 'fastgpu volume list'), or create one with 'fastgpu volume create workspace --size 50', then run 'fastgpu init --volume workspace'",
            );
        }
        match volumes.as_slice() {
            [volume] => Ok(volume.clone()),
            _ => {
                let labels: Vec<_> = volumes
                    .iter()
                    .map(|v| format!("{} ({}) — {} GB, {}", v.name, v.id, v.size, v.data_center))
                    .collect();
                Ok(volumes[choose(&labels)?].clone())
            }
        }
    }
    pub async fn volume(&mut self, command: VolumeCommand) -> Result<()> {
        let api = self.client()?;
        match command {
            VolumeCommand::List => print_json(&api.volumes().await?),
            VolumeCommand::Create {
                name,
                size,
                datacenter,
                tier,
            } => {
                if name.trim().is_empty() || datacenter.trim().is_empty() {
                    bail!("volume name and data center are required");
                }
                let volume = api.request(Method::POST, "/network-volumes",
                    Some(&json!({"name":name, "size":size, "dataCenter":datacenter, "type":tier}))).await?;
                print_json(&serde_json::from_value::<Volume>(volume)?)
            }
            VolumeCommand::Delete { selector, confirm } => {
                self.acquire()?;
                let volume = resolve_volume(&api.volumes().await?, &selector)?;
                if confirm != volume.id {
                    bail!("irreversible operation: specify --confirm {}", volume.id);
                }
                for pod in api.pods().await? {
                    if pod.status != "TERMINATED"
                        && pod.mounts.network.iter().any(|m| m.volume_id == volume.id)
                    {
                        bail!("volume attached to Pod {}; deletion refused", pod.id);
                    }
                }
                api.request(
                    Method::DELETE,
                    &format!("/network-volumes/{}", escape(&volume.id)),
                    None,
                )
                .await?;
                if self.config.volume == volume.id {
                    self.config.volume.clear();
                    self.save_config()?;
                }
                print_json(&json!({"deleted_volume_id":volume.id}))
            }
        }
    }
}
