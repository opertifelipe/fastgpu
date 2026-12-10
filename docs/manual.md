# fastgpu manual

## Workflow

fastgpu manages one disposable GPU Pod on RunPod. The home directory lives on the 200 GB container disk. The selected RunPod Network Volume is mounted at `/home/gpu/data` and survives Pod termination. The normal workflow is:

```sh
fastgpu volume list
# If none exists: fastgpu volume create model-cache --size 100
fastgpu init
fastgpu up --disk 200
fastgpu clone git@github.com:YOUR_ACCOUNT/YOUR_REPO.git
fastgpu shell YOUR_REPO
fastgpu code YOUR_REPO
fastgpu pull YOUR_REPO/outputs/ ./outputs
fastgpu down
```

`up` creates one new Pod only when the account contains no existing non-terminated Pods. An existing stopped Pod also blocks creation. `down` terminates standalone Pods across the account, regardless of name or local profile. RunPod requires cluster members to be removed through their cluster. Download your files before using it. There is no stop/resume workflow.

RunPod also treats the container disk as ephemeral across Pod restarts; back up required files before restarting through the console. See the [RunPod API disk definition](https://pkg.go.dev/github.com/runpod/go-sdk/v2/lib/types#CreatePodRequest).

## Installation

Supported npm platform: Linux x86-64 with glibc. Published builds use Debian Bookworm. Node.js must be 22.15+ within 22.x, or 24+. macOS, Windows, ARM64, and Alpine/musl packages are not supplied.

```sh
npm install -g fastgpu
fastgpu --version
```

Building from source requires Rust 1.91+, Cargo, make, and a C toolchain:

```sh
make install
export PATH="$HOME/.local/bin:$PATH"
```

OpenSSH and rsync are required for remote work; local Git is required by `clone`. Install Vim for `init` and `venv`. `code` requires local VS Code and its Remote - SSH extension. Docker is needed to build or test the GPU image.

The npm launcher reports the npm package version with `fastgpu --version`. The bundled Rust client and Docker worker use their own matching version.

Authenticate to RunPod with `RUNPOD_API_KEY` or runpodctl's `~/.runpod/config.toml`. The API key is read locally and is not automatically sent to the Pod environment.

## Local profile

The default directory is `$XDG_CONFIG_HOME/gpu`, falling back to `~/.config/gpu`. Override it with `GPU_CONFIG_DIR`.

| File | Purpose |
| --- | --- |
| `config.json` | Image, SSH key path, hardware requirements, and inference defaults |
| `pod.env` | Pod environment variables, edited with `venv` |
| `state.json` | Selected Pod, pending creation, and tunnel state |
| `id_ed25519`, `id_ed25519.pub` | Generated SSH identity |
| `ssh_config`, `known_hosts` | Managed SSH connection configuration |
| `lock` | Prevents overlapping profile mutations |

Config, state, and environment files created by fastgpu have mode 0600; profile directories have mode 0700. Keep credentials outside repositories. `config` never prints environment values or private keys.

## Commands

The public command set is `init`, `config`, `venv`, `volume`, `up`, `down`, `clone`, `shell`, `code`, `push`, `pull`, `deploy`, `undeploy`, `balance`, and `status`. Use `fastgpu COMMAND --help` for usage. Running fastgpu without a command displays help and creates no resources.

### fastgpu init

```sh
fastgpu init [--volume ID_OR_NAME] [--image IMAGE] [--ssh-key PATH] [--registry ID]
```

Saves the profile, ensures the SSH identity exists, and creates the private environment file if absent. In a terminal, opens Vim to define the variables for new Pods. Existing variables are preserved unless edited. Without a terminal, including JSON mode, skips Vim; use `fastgpu venv` later from a terminal.

The default image is `felipeoperti/fastgpu-workspace:latest`. Every `init` resets the image to this default unless `--image` is supplied and resets the default container disk to 200 GB. `--registry` selects a RunPod registry credential ID for a private image. `init` lists existing Network Volumes through the RunPod API. It uses the explicit ID or unique name, a previously selected volume, or the sole available volume. With several candidates it prompts in a terminal; in automation, pass `--volume`. An empty list requires an explicit `volume create` before retrying. No resources are created by `init`.

If the selected SSH private key is absent, fastgpu generates an unencrypted Ed25519 key. An existing key must also have its `.pub` file. An encrypted user-supplied key requires suitable local SSH agent configuration.

### fastgpu volume

```sh
fastgpu volume list
fastgpu volume create NAME --size GB [--datacenter ID] [--type STANDARD|HIGH_PERFORMANCE]
fastgpu volume delete ID_OR_NAME --confirm VOLUME_ID
```

`list` shows account Network Volumes, including IDs, names, data centers and capacities. `create` allocates paid storage. The size range is 10–4096 GB. Defaults are `EU-RO-1` and `STANDARD`. Run `fastgpu init --volume ID_OR_NAME` to select the volume. Its data center determines where `up` looks for GPUs.

`delete` permanently destroys a detached volume and all its files. Confirmation requires the exact ID even when selecting by name. An attachment to a Pod blocks deletion. After deleting the configured volume, select another with `init`.

### fastgpu config

```sh
fastgpu config
```

Prints effective configuration and `environment_file` as JSON without contacting RunPod. Initial defaults include 24 GB minimum VRAM, 32 GB minimum RAM, CUDA 13.0, 200 GB container disk, 131072 context tokens, and local API port 8080. The context default does not guarantee that every model fits every eligible GPU.

### fastgpu venv

```sh
fastgpu venv
```

Opens Vim to view, add, change, or delete environment variables for future Pods. It requires an interactive terminal and cannot use `--json`. Save with `:wq`; `:cq` exits without applying changes. A temporary private draft is validated before replacing the saved file. Invalid edits leave the saved file unchanged.

Use one `NAME=value` assignment per line:

```dotenv
# Comments and blank lines are allowed.
HF_TOKEN=your_hugging_face_token
EXPERIMENT_NAME="experiment with spaces"
EMPTY_VALUE=
```

Names use letters, digits, and underscores and cannot begin with a digit. An optional `export ` prefix is accepted. Matching outer single or double quotes are removed. Values remain literal: `$VARIABLE`, backslashes, `$(command)`, and `#` in a value are not expanded. Inline comments and multiline values are not supported. Repeated names use their last value.

`PUBLIC_KEY`, `GPU_WORKSPACE_ID`, `RUNPOD_POD_ID`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `PWD`, `OLDPWD`, `SHLVL`, and `_` are reserved. Other variables are sent in the create-Pod request and exported into SSH login shells and VS Code remote sessions. Values can intentionally override image defaults.

Edits apply at the next Pod creation. To apply changes, download required work, run `down`, then `up`. This command edits environment variables, not Python virtual environments.

### fastgpu up

```sh
fastgpu up [--small | --medium | --large | --xlarge] [--disk GB]
           [--max-price USD_PER_HOUR] [--min-vram GB] [--image IMAGE] [--dry-run]
```

Lists all account Pods first. If any non-terminated Pod exists, returns an error saying a Pod is already active. The selected Pod is never reused or restarted by `up`. Use `down` before creating a replacement.

Creates one Secure Cloud On-Demand NVIDIA GPU Pod with a container disk, SSH, and the configured environment. The selected Network Volume is attached at `/home/gpu/data`. GPU selection runs in its data center, subject to the configured minimum CUDA, VRAM, RAM, and price requirements.

| Size | Compute list price | Selection |
| --- | --- | --- |
| `--small` (default) | Below $1.50/hour | Cheapest compatible offer |
| `--medium` | $1.50 to below $3.50/hour | Closest to $3/hour |
| `--large` | $3.50 to $5/hour inclusive | Cheapest compatible offer |
| `--xlarge` | Above $5/hour | Cheapest compatible offer |

`--disk` defaults to 200 GB and must be at least 20 GB. Overrides apply only to this invocation. `--max-price` limits compute price, excluding disk charges and total accumulated spending. The returned compute rate is checked after creation; an excessive rate triggers deletion of that newly created Pod.

`--dry-run` prints offers, volume, image, disk, and hardware requirements without creating a Pod, generating a key, or saving Pod state. Environment values are omitted. `up` waits up to 25 minutes for SSH and the image readiness marker; it does not download models or copy local project files.

A request whose outcome is uncertain is recorded locally and blocks another creation. Inspect `status` and reconcile with `down` before trying again. Only an explicit capacity rejection permits trying a different GPU offer.

### fastgpu down

```sh
fastgpu down
```

**Permanently terminates standalone Pods across the RunPod account**, including stopped Pods and Pods created outside fastgpu. Files on their container disks are deleted. Network Volumes and their storage charges survive. Cluster member Pods are listed and block creation. The RunPod API rejects individual deletion of these members, and `down` reports the failure. It works even with missing local Pod state or more than one Pod.

Closes managed local tunnels, requests all Pod deletions, and waits for termination. A failure on one Pod does not prevent attempts to delete the others. Local state is cleared only after all requested terminations succeed. If a failure is reported, inspect `status` and retry `down`. With no Pods, clears obsolete local state.

### fastgpu clone

```sh
fastgpu clone URL
```

Clones an HTTPS or SSH Git URL into `/home/gpu/REPO_NAME`. Existing destinations are refused. Supported forms include:

```sh
fastgpu clone https://github.com/YOUR_ACCOUNT/YOUR_REPO.git
fastgpu clone git@github.com:YOUR_ACCOUNT/YOUR_REPO.git
fastgpu clone ssh://git@git.example.invalid:2222/team/YOUR_REPO.git
```

Git authenticates locally using its normal configuration, credential helpers, and SSH credentials. fastgpu creates a temporary bare clone, packages its refs and objects in a Git bundle, and transfers the bundle over SSH/rsync to a private directory on the Pod. Empty repositories are initialized directly. The checkout keeps the original `origin` URL. Temporary transfer data is cleaned up; local credential files and private keys are not copied or forwarded.

Local temporary space must hold the bare repository and its bundle. Git LFS objects and submodules are not downloaded automatically. Later private Git operations performed directly on the Pod require authentication configured there. URLs with embedded HTTPS credentials, passwords, query strings, or fragments are rejected; use local credential management.

### fastgpu shell

```sh
fastgpu shell [DIRECTORY] [--tty] [-- COMMAND ARGUMENTS...]
```

Opens an interactive login shell as `gpu`. Without a directory, starts in `/home/gpu`. `fastgpu shell YOUR_REPO` starts inside `/home/gpu/YOUR_REPO`.

To run a program, use `--` after the directory:

```sh
fastgpu shell -- nvidia-smi
fastgpu shell YOUR_REPO -- python train.py
fastgpu shell YOUR_REPO -- bash -lc 'python train.py > training.log 2>&1'
```

Arguments are quoted and passed literally. Pipes, redirects, and shell expansion require an explicit shell such as `bash -lc`. The remote program's exit status is preserved. `--tty` allocates a terminal for a command. JSON mode requires a command and disallows `--tty`.

### fastgpu code

```sh
fastgpu code [DIRECTORY]
```

Opens the Pod home or a directory under it using local VS Code Remote - SSH. The directory must exist. For example, `fastgpu code YOUR_REPO` opens the cloned repository. A managed SSH `Include` is added to `~/.ssh/config` while preserving existing entries. VS Code Server, extensions, and settings are stored on the Pod disk and disappear when it is destroyed.

### fastgpu push and fastgpu pull

```sh
fastgpu push LOCAL_SOURCE REMOTE_DESTINATION
fastgpu pull REMOTE_SOURCE LOCAL_DESTINATION
```

Copy files once using rsync over SSH. Relative remote paths start at `/home/gpu`; `home:PATH` is also accepted. Absolute paths are allowed for transfers. Paths that escape a relative home root are refused.

```sh
fastgpu push ./data/ YOUR_REPO/data
fastgpu push ./custom.gguf models
fastgpu pull YOUR_REPO/outputs/ ./outputs
fastgpu pull /tmp/training.log ./logs
```

A source ending in `/` copies its contents; otherwise the source directory itself is copied. Destination directories are created when needed. Same-name files can be updated; destination-only files are retained. `.venv/`, `__pycache__/`, `.env`, `.env.*`, `*.pem`, and `*.key` are excluded in both directions. Transfers require the selected Pod to be reachable and do not provide continuous synchronization.

### fastgpu deploy

```sh
fastgpu deploy --available
fastgpu deploy [MODEL_OR_PATH] [--engine llama.cpp|ollama|vllm]
               [--name NAME] [--context TOKENS] [--local-port PORT]
               [--min-vram GB] [--max-price USD_PER_HOUR]
               [--hf] [--tokenizer ID_OR_PATH] [--modelfile PATH]
               [--arg=ENGINE_ARGUMENT ...]
```

Defaults to `qwen3.8-27b` with llama.cpp. `--available` lists the two downloadable presets and sizes locally, even before `init`. These presets are pinned to their filenames, revisions, sizes, and SHA-256 checksums:

| Preset | Approximate size | Format |
| --- | --- | --- |
| `qwen3.8-27b` | 16.5 GB | UD-Q4_K_M GGUF |
| `qwen4-35b-a3b` | 32.9 GB | Q4_K_M GGUF, three parts |

With no existing account Pods, creates a default small Pod with a 200 GB disk. With exactly one existing Pod selected by this profile, deploys there. Other existing Pods or multiple Pods cause an error; run `status`, then `down` before creating a replacement. To choose another disk or GPU size, run `up` first.

Downloads missing preset files on the Pod, verifies them, starts one inference service, waits for readiness, and opens a loopback SSH tunnel. An identical ready deployment is reused. Changing the engine or model replaces the previous service. Missing GGUF parts are downloaded to `~/data/llama.cpp-models`. The Hugging Face Hub model cache is `~/data/hf_models` (`HF_HUB_CACHE`), including for vLLM downloads. Attaching the same volume to the next Pod reuses its cache. Hugging Face login files stay in the disposable home by default.

```sh
fastgpu deploy qwen3.8-27b --context 16384
fastgpu deploy qwen4-35b-a3b --context 16384
fastgpu deploy models/custom.gguf --name custom --context 4096
fastgpu deploy models/custom.gguf --engine ollama --name custom --context 4096
fastgpu deploy checkpoints/experiment --engine vllm --context 4096
fastgpu deploy --engine vllm --hf ORGANIZATION/MODEL --context 4096
```

Custom model and Modelfile paths must resolve inside `/home/gpu`. llama.cpp requires GGUF; deploy split GGUFs through their first part. vLLM supports compatible checkpoints and Hugging Face IDs; GGUF input requires `--tokenizer`. Ollama supports compatible imports and optional Modelfiles. Compatibility and memory requirements depend on the engine and model.

Context range is 512–262144 tokens; the profile default is 131072. Choose a value that fits the GPU. `--arg` is repeatable and accepts engine arguments; CLI-managed model, host, port, context, tokenizer, and related options are reserved. Ollama customization uses `--modelfile` rather than `--arg`.

The API is exposed at `http://127.0.0.1:8080/v1` by default:

```sh
curl http://127.0.0.1:8080/v1/models
```

The remote service listens on loopback. `deploy` waits up to 20 minutes for model readiness after remote deployment. Failures leave the Pod available for inspection; use `down` to release compute when finished. To change the local tunnel port, run `undeploy` before deploying with another `--local-port`.

### fastgpu undeploy

```sh
fastgpu undeploy
```

Stops the remote inference service and closes the managed local SSH tunnel. Keeps the Pod, downloaded models, deployment manifest, and files. Pod compute charges continue.

### fastgpu balance

```sh
fastgpu balance
```

Show the available RunPod account credit in USD. Prints `balance_usd` as JSON. Requires RunPod credentials, but no selected Pod. Does not modify resources.

### fastgpu status

```sh
fastgpu status
```

Lists all account Pods and local state, even when no Pod is selected locally. Shows Pod IDs, statuses, hardware, image, and compute rate. RunPod supplies live SSH mappings only when fastgpu fetches an individual Pod for a connection. Environment and registry credential values are omitted. Requires RunPod API access. Does not modify local or remote resources.

## Remote image

The client and image worker must both use fastgpu 0.5.0. The image includes Python, uv, Git, GitHub CLI, Codex, Vim, tmux, llama.cpp, Ollama, vLLM, SSH, rsync, and passwordless sudo for `gpu`.

| Data | Pod path |
| --- | --- |
| Home and repositories | `/home/gpu` |
| Preset models | `/home/gpu/data/llama.cpp-models` |
| Inference log | `/home/gpu/.gpu/logs/inference.log` |
| Deployment manifest | `/home/gpu/.gpu/deployment.json` |
| Ollama store | `/home/gpu/.gpu/ollama/models` |
| Hugging Face Hub model cache | `/home/gpu/data/hf_models` |
| PyTorch, uv, and other local caches | `/home/gpu/.cache` |
| Codex environment guidance | `/home/gpu/.codex/AGENTS.md` |

Home is a normal directory on the container disk. Startup requires the Network Volume mounted at `/home/gpu/data`. There are no editor persistence or restore services. Existing Codex guidance is preserved when a container restarts; initial guidance only describes the RunPod environment.

Build and test locally:

```sh
make image
make test-image
```

To select a custom build:

```sh
make image IMAGE=YOUR_ACCOUNT/fastgpu-workspace:0.5.0
fastgpu init --image YOUR_ACCOUNT/fastgpu-workspace:0.5.0
```

Make the image available in a registry before creating a Pod from it. Updating the local executable does not rebuild or publish the image.

## Migration from earlier releases

Back up required remote files before replacing an older Pod. Use this release's `status` to inspect the account and `down` to delete existing Pods. Run `init` to select the published default image, then create a fresh Pod. Custom images must include the matching worker. Existing profiles retain their selected volume ID.

An existing volume appears at `~/data` with its contents intact. Earlier fastgpu images placed preset GGUFs under `.gpu/models` on that volume. To reuse them, copy the desired GGUF files from `~/data/.gpu/models` into `~/data/llama.cpp-models`; the worker verifies them before use. Old `vol:` paths and removed commands are rejected. The shell's positional directory replaces the former command-first syntax: use `fastgpu shell YOUR_REPO -- COMMAND`.

## Automation and troubleshooting

Global flags apply to all commands:

| Flag | Behavior |
| --- | --- |
| `--json` | Emit one result envelope on stdout; never prompt |
| `--timeout SECONDS` | Bound the whole local operation, 1–604800 seconds |
| `--progress` | Report elapsed time every 15 seconds on stderr |

```sh
fastgpu --json config
fastgpu --json up --dry-run --disk 200 --max-price 1.50
fastgpu --json --timeout 1800 up --max-price 1.50
fastgpu --json shell YOUR_REPO -- python evaluate.py
fastgpu --json status
```

The envelope contains `schema_version`, `ok`, `data`, `output`, and `output_truncated`. Errors add `error.code`, `error.message`, and `error.exit_code`. JSON mode writes heartbeats to stderr. Remote output is bounded; do not print secrets through a remote command if the output will be logged.

| Exit code | Typical category |
| --- | --- |
| 2 | Invalid argument |
| 3 | Configuration |
| 4 | Authentication/API permission |
| 5 | RunPod API error |
| 6 | Conflict, existing Pod, or locked profile |
| 7 | Resource not found |
| 8 | GPU capacity unavailable |
| 1 | Other operation failure, including a missing local dependency |
| 124 | Timeout |
| 130 / 143 | Interrupt / termination |

Other subprocess failures preserve their exit status. Timeouts and interruptions can leave a Pod or remote program running. Inspect `status` before retrying and use `down` to release account Pods when finished.

If startup fails, inspect the RunPod console and `status`. Once SSH is reachable, use `fastgpu shell -- nvidia-smi` and inspect inference logs with `fastgpu shell -- tail -n 100 /home/gpu/.gpu/logs/inference.log`. Keep long-running jobs in tmux if they should outlive a shell connection.

Run `make test` for formatting, Rust fixture tests, and Clippy; `make test-npm` validates the npm launcher and offline archive installation. `make test-image` checks a local container without a GPU, including a required volume, environment export over SSH, a fresh home after replacement, and an offline read from the retained model cache. These checks do not validate real RunPod capacity, model downloads at full size, GPU performance, or engine/model memory compatibility.
