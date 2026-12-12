use crate::{
    config::{App, DATA_DIR, DEFAULT_IMAGE, print_json},
    engines::{
        default_model_name, model_path, ready_model, validate_deployment, worker_deploy,
        worker_ready,
    },
    models::{MODEL_ALIAS, preset, preset_aliases},
    ssh::remote_path,
    volume::VolumeCommand,
    worker::{Deployment, supervisor, worker_serve},
};
use anyhow::{Context, Result, bail};
use clap::{Args, CommandFactory, Parser, Subcommand};
use serde_json::json;
use std::{
    io::{IsTerminal, Read},
    time::Duration,
};

const HELP_BANNER: &str = r#"  __           _
 / _| __ _ ___| |_ __ _ _ __  _   _
| |_ / _` / __| __/ _` | '_ \| | | |
|  _| (_| \__ \ || (_| | |_) | |_| |
|_|  \__,_|___/\__\__, | .__/ \__,_|
                  |___/|_|
"#;

#[derive(Parser)]
#[command(name = "fastgpu", before_help = HELP_BANNER, about = "Your remote GPU environment on RunPod", version = concat!("version ", env!("CARGO_PKG_VERSION")))]
pub struct Cli {
    #[arg(
        long,
        global = true,
        help = "Return one JSON result envelope; never prompt"
    )]
    pub json: bool,
    #[arg(long, global = true, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..=604800), help = "Limit the operation's wait; cloud resources may remain running")]
    pub timeout: Option<u64>,
    #[arg(
        long,
        global = true,
        help = "Report elapsed time on stderr (automatic with --json)"
    )]
    pub progress: bool,
    #[command(subcommand)]
    pub command: Option<Commands>,
}
#[derive(Subcommand)]
pub enum Commands {
    /// Configure the image, SSH key, and Pod environment variables
    ///
    /// Opens Vim for environment variables in a terminal. Creates no cloud resources.
    Init {
        #[arg(long, default_value = DEFAULT_IMAGE, help = "Container image for new Pods")]
        image: String,
        /// Existing Network Volume ID or unique name
        #[arg(long, default_value = "")]
        volume: String,
        #[arg(
            long,
            help = "Local private SSH key path; its .pub file must also exist"
        )]
        ssh_key: Option<String>,
        #[arg(long, help = "RunPod registry credential ID for a private image")]
        registry: Option<String>,
    },
    /// Show configuration and environment file location without secret values
    Config,
    /// View, add, or edit Pod environment variables in Vim
    ///
    /// Changes apply to the next Pod. Requires an interactive terminal.
    Venv,
    /// Manage RunPod Network Volumes
    Volume {
        #[command(subcommand)]
        command: VolumeCommand,
    },
    /// Create one Pod with a 200 GB container disk; refuse if any Pod exists
    Up(Up),
    /// Delete this profile's Pod and its disposable disk
    Down {
        /// Also delete unrelated standalone Pods and their disks across the account
        #[arg(long)]
        all: bool,
    },
    /// Sync this project and execute a command on the running GPU
    Run {
        /// Allocate a terminal for the remote command
        #[arg(long)]
        tty: bool,
        #[arg(last = true, required = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Open a shell in the Pod home or a repository
    ///
    /// Examples: fastgpu shell; fastgpu shell my-repo;
    /// fastgpu shell my-repo -- python train.py
    Shell {
        /// Directory relative to /home/gpu; omit to use home
        directory: Option<String>,
        #[arg(long, help = "Allocate a terminal when running a command")]
        tty: bool,
        /// Optional remote command, following --
        #[arg(last = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Clone a Git URL into the Pod home using local Git credentials
    Clone { url: String },
    /// Open the Pod home or a repository in local VS Code
    Code { directory: Option<String> },
    /// Upload local files to the Pod using rsync
    Push { source: String, destination: String },
    /// Download Pod files to this computer using rsync
    Pull { source: String, destination: String },
    /// Serve a GGUF with llama.cpp and open its local tunnel
    ///
    /// Presets: qwen3.8-27b (default), qwen4-35b-a3b.
    /// Creates a Pod if none exists, or uses the single Pod created by up.
    Deploy(Deploy),
    /// Stop inference and close its tunnel; keep the Pod running
    Undeploy,
    /// Show the available RunPod account credit in USD
    Balance,
    /// Show account Pods, runtime, estimated compute cost and live connectivity
    Status,
    // Internal protocol used by the matching container image.
    #[command(hide = true)]
    Worker {
        #[command(subcommand)]
        command: WorkerCommand,
    },
}
#[derive(Args, Default)]
pub struct Up {
    #[arg(
        long,
        group = "size",
        help = "Cheapest compatible GPU below $1.50/hour (default)"
    )]
    small: bool,
    #[arg(
        long,
        group = "size",
        help = "GPU closest to $3/hour, from $1.50 to below $3.50/hour"
    )]
    medium: bool,
    #[arg(
        long,
        group = "size",
        help = "Cheapest compatible GPU from $3.50 to $5/hour"
    )]
    large: bool,
    #[arg(long, group = "size", help = "Cheapest compatible GPU above $5/hour")]
    xlarge: bool,
    #[arg(long, help = "Show the plan without creating resources")]
    dry_run: bool,
    #[arg(
        long,
        help = "Maximum compute price in USD/hour; storage is billed separately"
    )]
    max_price: Option<f64>,
    #[arg(long, help = "Minimum GPU VRAM in GB (default: profile min_vram_gb)")]
    min_vram: Option<i64>,
    #[arg(
        long,
        help = "Container image for a new Pod; does not replace an existing Pod"
    )]
    image: Option<String>,
    #[arg(long, help = "Container disk in GB, at least 20 (default: 200)")]
    disk: Option<i64>,
}
impl Up {
    fn size(&self) -> &'static str {
        if self.medium {
            "medium"
        } else if self.large {
            "large"
        } else if self.xlarge {
            "xlarge"
        } else {
            "small"
        }
    }
}
#[derive(Args)]
pub struct Deploy {
    /// List downloadable presets locally
    #[arg(long, conflicts_with_all = ["target", "engine", "name", "args", "min_vram", "context", "local_port", "max_price", "reconnect"])]
    available: bool,
    /// Reopen the tunnel to the already running model without deploying
    #[arg(long, conflicts_with_all = ["target", "engine", "name", "args", "min_vram", "context", "max_price"])]
    reconnect: bool,
    /// Preset alias or remote GGUF path
    #[arg(value_name = "MODEL_OR_PATH", default_value = MODEL_ALIAS)]
    target: String,
    #[arg(long, default_value = "llama.cpp", value_parser = ["llama.cpp"], hide = true)]
    engine: String,
    #[arg(long, default_value = "", help = "Model name in the local API")]
    name: String,
    #[arg(
        long = "arg",
        help = "Additional engine argument; repeatable, e.g. --arg=--metrics"
    )]
    args: Vec<String>,
    #[arg(long, help = "Minimum GPU VRAM in GB when creating a Pod")]
    min_vram: Option<i64>,
    #[arg(
        long,
        help = "Context length in tokens, 131072..262144 for presets (default: 131072), 512..262144 for custom GGUF"
    )]
    context: Option<i64>,
    #[arg(
        long,
        help = "Local loopback port for the model API (default: profile local_port)"
    )]
    local_port: Option<i64>,
    #[arg(long, help = "Maximum compute price in USD/hour when creating a Pod")]
    max_price: Option<f64>,
}
#[derive(Subcommand)]
pub enum WorkerCommand {
    Serve,
    Ready {
        #[arg(long)]
        wait: bool,
    },
    Stop,
    Deploy,
}

pub async fn execute() -> Result<()> {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error)
            if matches!(
                error.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) =>
        {
            crate::output::line(format_args!("{}", error.to_string().trim_end_matches('\n')));
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    let Some(command) = cli.command else {
        crate::output::line(format_args!("{}", Cli::command().render_help()));
        return Ok(());
    };
    if matches!(&command, Commands::Deploy(d) if d.available) {
        return print_json(&preset_aliases().map(|alias| {
            let model = preset(alias).unwrap();
            json!({"model":alias,"min_vram_gb":model.min_vram_gb,"size_bytes":model.files.iter().map(|f| f.size).sum::<u64>()})
        }));
    }
    crate::output::supervise(
        async { App::new()?.dispatch(command).await },
        cli.timeout,
        cli.progress,
    )
    .await
}
impl App {
    pub async fn dispatch(&mut self, command: Commands) -> Result<()> {
        if matches!(
            &command,
            Commands::Init { .. }
                | Commands::Venv
                | Commands::Up(_)
                | Commands::Down { .. }
                | Commands::Deploy(_)
                | Commands::Undeploy
        ) {
            self.acquire()?;
        }
        match command {
            Commands::Init {
                image,
                volume,
                ssh_key,
                registry,
            } => {
                self.config.image = image;
                self.config.container_disk_gb = 200;
                if let Some(value) = ssh_key {
                    self.config.ssh_key = value;
                }
                if let Some(value) = registry {
                    self.config.registry = value;
                }
                self.config.volume = self.select_volume(&self.client()?, &volume).await?.id;
                self.ensure_key().await?;
                self.ensure_environment()?;
                if !crate::output::enabled() && std::io::stdin().is_terminal() {
                    self.edit_environment().await?;
                }
                self.save_config()?;
                crate::output::outputln!(
                    "Configuration saved: {}",
                    self.dir.join("config.json").display()
                );
                self.show_config()
            }
            Commands::Volume { command } => self.volume(command).await,
            Commands::Config => self.show_config(),
            Commands::Venv => self.edit_environment().await,
            Commands::Up(options) => {
                let size = options.size();
                if let Some(value) = options.max_price {
                    self.config.max_price = value;
                }
                if let Some(value) = options.min_vram {
                    self.config.min_vram_gb = value;
                }
                if let Some(value) = options.image {
                    self.config.image = value;
                }
                self.config.container_disk_gb = options.disk.unwrap_or(200);
                let pod = self.up(size, options.dry_run).await?;
                if !options.dry_run {
                    print_json(&json!({"pod":pod,"local":self.state}))?;
                }
                Ok(())
            }
            Commands::Down { all } => self.down(all).await,
            Commands::Status => self.status().await,
            Commands::Run { tty, command } => {
                if crate::output::enabled() && tty {
                    return Err(crate::output::failure(
                        "INVALID_ARGUMENT",
                        2,
                        "JSON mode disallows --tty",
                    )
                    .into());
                }
                let pod = self.selected(&self.client()?).await?;
                let remote = self.sync_project(&pod).await?;
                self.execute_at(&pod, &remote, tty, &command).await
            }
            Commands::Balance => {
                print_json(&json!({"balance_usd":self.client()?.balance().await?}))
            }
            Commands::Clone { url } => {
                self.clone_repository(&self.selected(&self.client()?).await?, &url)
                    .await
            }
            Commands::Shell {
                directory,
                mut tty,
                mut command,
            } => {
                if crate::output::enabled() && (tty || command.is_empty()) {
                    return Err(crate::output::failure(
                        "INVALID_ARGUMENT",
                        2,
                        "JSON mode requires a shell command following -- without --tty",
                    )
                    .into());
                }
                let remote = remote_path(directory.as_deref().unwrap_or(""))?;
                let pod = self.selected(&self.client()?).await?;
                if command.is_empty() {
                    command = vec!["bash".into(), "-l".into()];
                    tty = true;
                }
                self.execute_at(&pod, &remote, tty, &command).await
            }
            Commands::Code { directory } => {
                self.open_code(
                    &self.selected(&self.client()?).await?,
                    directory.as_deref().unwrap_or(""),
                )
                .await
            }
            Commands::Push {
                source,
                destination,
            } => {
                self.transfer(
                    &self.selected(&self.client()?).await?,
                    &source,
                    &destination,
                    true,
                )
                .await
            }
            Commands::Pull {
                source,
                destination,
            } => {
                self.transfer(
                    &self.selected(&self.client()?).await?,
                    &destination,
                    &source,
                    false,
                )
                .await
            }
            Commands::Deploy(options) => self.deploy(options).await,
            Commands::Undeploy => {
                let pod = self.selected(&self.client()?).await?;
                self.check_worker(&pod).await?;
                self.close_tunnel(&pod).await;
                self.save_state()?;
                self.remote(
                    &pod,
                    &["fastgpu", "worker", "stop"],
                    None,
                    false,
                    false,
                    false,
                )
                .await?;
                Ok(())
            }
            Commands::Worker { command } => match command {
                WorkerCommand::Serve if crate::output::enabled() => Err(crate::output::failure(
                    "INVALID_ARGUMENT",
                    2,
                    "worker serve replaces the process and cannot use JSON mode",
                )
                .into()),
                WorkerCommand::Serve => worker_serve(),
                WorkerCommand::Ready { wait } => worker_ready(wait).await,
                WorkerCommand::Stop => supervisor("stop").await,
                WorkerCommand::Deploy => {
                    let mut data = Vec::new();
                    std::io::stdin().take(1 << 20).read_to_end(&mut data)?;
                    worker_deploy(serde_json::from_slice(&data)?).await
                }
            },
        }
    }
    fn show_config(&self) -> Result<()> {
        let mut config = serde_json::to_value(&self.config)?;
        config["environment_file"] = json!(self.dir.join("pod.env"));
        print_json(&config)
    }
    async fn deploy(&mut self, options: Deploy) -> Result<()> {
        if let Some(v) = options.min_vram {
            self.config.min_vram_gb = v;
        }
        if let Some(v) = options.context {
            self.config.context_tokens = v;
        }
        if let Some(v) = options.local_port {
            self.config.local_port = v;
        }
        if let Some(v) = options.max_price {
            self.config.max_price = v;
        }
        let mut d = Deployment {
            model: if options.name.is_empty() {
                default_model_name(&options.target)
            } else {
                options.name
            },
            engine: options.engine,
            target: options.target,
            args: options.args,
            context: self.config.context_tokens,
            ..Deployment::default()
        };
        let preset = preset(&d.target);
        if preset.is_none() {
            d.target = model_path(&d.target)?;
        }
        if !options.reconnect {
            validate_deployment(&d)?;
            if self.config.min_vram_gb < 1
                || !self.config.max_price.is_finite()
                || self.config.max_price < 0.0
            {
                bail!("invalid VRAM requirement or price limit");
            }
            if let Some(model) = &preset {
                self.config.min_vram_gb = self.config.min_vram_gb.max(model.min_vram_gb);
            }
        } else if options.local_port.is_none() && self.state.tunnel_port != 0 {
            self.config.local_port = self.state.tunnel_port;
        }
        let port = self.config.local_port;
        let reuse = self.check_port(&self.state.pod_id, port).await?;
        let api = self.client()?;
        let pods: Vec<_> = api
            .pods()
            .await?
            .into_iter()
            .filter(|p| p.status != "TERMINATED")
            .collect();
        let pod = match pods.as_slice() {
            [] if options.reconnect => bail!("no running Pod to reconnect to"),
            [] if preset.is_none() && !std::path::Path::new(&d.target).starts_with(DATA_DIR) => {
                bail!("custom GGUF files on the disposable disk require fastgpu up and fastgpu push first")
            }
            [] => {
                if reuse { self.check_port("", port).await?; }
                self.config.container_disk_gb = 200;
                self.up("small", false).await?
            }
            [pod] if self.state.managed && pod.id == self.state.pod_id => self.selected(&api).await?,
            _ => return Err(crate::output::failure("CONFLICT", 6,
                "deploy requires the single Pod created by fastgpu up; inspect fastgpu status before creating another").into()),
        };
        if !pod
            .mounts
            .network
            .iter()
            .any(|m| m.volume_id == self.config.volume && m.path == DATA_DIR)
        {
            bail!(
                "the Pod does not have the selected Network Volume mounted at {DATA_DIR}; check fastgpu config and fastgpu status"
            );
        }
        if !options.reconnect
            && let Some(model) = preset
            && pod.gpu.memory.round() < model.min_vram_gb as f64
        {
            bail!(
                "{} needs a GPU with at least {} GB VRAM. Selected GPU reports {} GB. Use fastgpu up --min-vram {} when creating a replacement",
                d.target,
                model.min_vram_gb,
                pod.gpu.memory,
                model.min_vram_gb
            );
        }
        self.check_worker(&pod).await?;
        if options.reconnect {
            let model = self
                .remote_output(&pod, &["fastgpu", "worker", "ready"])
                .await
                .context("no ready inference service to reconnect to")?;
            d.model = model.trim().to_owned();
        } else {
            let started = tokio::time::Instant::now();
            self.remote(
                &pod,
                &["fastgpu", "worker", "deploy"],
                Some(&serde_json::to_vec(&d)?),
                false,
                false,
                false,
            )
            .await?;
            tokio::time::timeout(Duration::from_secs(20 * 60),
                self.remote_output(&pod, &["fastgpu", "worker", "ready", "--wait"])
            ).await
                .context("model not ready: inspect ~/.gpu/logs/inference.log through fastgpu shell; the Pod remains running")?
                .context("readiness check failed. Inspect fastgpu status and ~/.gpu/logs/inference.log")?;
            eprintln!("Model ready in {:.1}s", started.elapsed().as_secs_f32());
        }
        let base = format!("http://127.0.0.1:{port}");
        if options.reconnect && reuse && ready_model(&base, &d.model).await.is_err() {
            self.close_tunnel(&pod).await;
            self.save_state()?;
        }
        self.tunnel(&pod, port).await?;
        ready_model(&base, &d.model).await?;
        crate::output::outputln!(
            "Engine: {}\nModel: {}\nBase URL: http://127.0.0.1:{}/v1",
            d.engine,
            d.model,
            self.config.local_port
        );
        if crate::output::enabled() {
            print_json(&json!({"pod_id":pod.id,"engine":d.engine,"model":d.model,
                "base_url":format!("http://127.0.0.1:{}/v1", self.config.local_port)}))?;
        }
        Ok(())
    }
}
