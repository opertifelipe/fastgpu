<img src="logo/fastgpu-logo.svg" alt="fastgpu logo" width="420">

A Rust CLI for using **one disposable RunPod GPU Pod** as an extension of your computer. Run local projects remotely, use SSH or VS Code, and serve GGUF models through llama.cpp on localhost.

`fastgpu up` creates a Pod with a **200 GB container disk**. Change its size with `--disk GB`. The selected RunPod Network Volume is mounted at **`/home/gpu/data`**. Any existing Pod blocks startup. **`fastgpu down` deletes only the Pod managed by this profile and its container disk.** Files on the Network Volume survive.

## Install

```sh
npm install -g fastgpu
fastgpu --help
```

The npm package supports Linux x86-64 with glibc and requires Node.js 22.15+ within the 22.x series, or Node.js 24+. To build from source, install Rust 1.91+, a C toolchain, and make:

```sh
make install
export PATH="$HOME/.local/bin:$PATH"
```

Remote operations require OpenSSH and rsync. Cloning and running Git projects also require local Git. Editing Pod environment variables requires Vim. VS Code access requires local `code` and the Remote - SSH extension.

## Start a Pod

Supply your RunPod API key through `RUNPOD_API_KEY` or runpodctl's `~/.runpod/config.toml`. To enter it without saving its value in Bash history:

```bash
read -rs -p 'RunPod API key: ' RUNPOD_API_KEY
printf '\n'
export RUNPOD_API_KEY
```

Select a Network Volume in `init` and enter Pod environment variables in Vim. To see the existing volumes, run `fastgpu volume list`. If the list is empty, create one first (storage is billed independently of compute):

```sh
fastgpu volume create model-cache --size 100 --datacenter EU-RO-1
```

With a single volume, `init` selects it automatically. To specify one explicitly, use `fastgpu init --volume ID_OR_NAME`.

```sh
fastgpu init
fastgpu config
fastgpu up --dry-run
fastgpu up
# Or choose a different container disk size:
# fastgpu up --disk 300
```

The default image is `felipeoperti/fastgpu-workspace:latest`. An SSH key is generated if needed. No Pod is created by `init`. In a terminal, `init` opens the environment file; without a terminal, it creates the file for later editing.

`up` selects a compatible On-Demand NVIDIA GPU, creates a new Pod, and waits for SSH. It never resumes or reuses an existing Pod. Stopped Pods also block startup. GPU selection uses the volume's data center and the `--small`, `--medium`, `--large`, and `--xlarge` size bands; `--small` is the default.

## Run a local project on the GPU

From your local project directory, with a Pod running, execute your usual command through fastgpu.

```sh
fastgpu run -- python train.py
# Or use dependencies declared in pyproject.toml
fastgpu run -- uv run python train.py
```

Edit locally and repeat. Each invocation syncs changes, including uncommitted files, and runs from the corresponding directory on the Pod. Git ignores, common credential exclusions and your optional `.fastgpuignore` apply. Outside Git, the current folder is the project.

The sync is one way. Destination-only files stay on the Pod, including files deleted locally. Save important results under `/home/gpu/data` or use `pull` with the printed remote path before `down`. The image includes Python and uv. Declare training dependencies such as PyTorch in your project.

## Pod environment variables

```sh
fastgpu venv
```

This opens Vim to view, add, remove, or change variables. Use one literal `NAME=value` assignment per line:

```dotenv
HF_TOKEN=your_hugging_face_token
EXPERIMENT_NAME=my-experiment
```

Values are stored in the private local profile and sent to the next Pod at creation. They are also available in SSH and VS Code sessions. Changes require a new Pod to take effect. `venv` edits environment variables; it does not create a Python virtual environment. `config` shows the file location without printing values.

## Clone and work remotely

```sh
fastgpu clone git@github.com:YOUR_ACCOUNT/YOUR_REPO.git
fastgpu shell
fastgpu shell YOUR_REPO
fastgpu code YOUR_REPO
fastgpu shell YOUR_REPO -- python train.py
```

Cloning authenticates with your **local Git configuration and credentials**, transfers the repository, and sets its `origin` to the supplied URL. The checkout is placed at `/home/gpu/YOUR_REPO`. Local credentials and SSH private keys are not installed on the Pod. Later authenticated Git operations on the Pod need their own authentication. Git LFS objects and submodules are not fetched automatically.

```sh
fastgpu push ./data/ YOUR_REPO/data
fastgpu pull YOUR_REPO/outputs/ ./outputs
```

Paths are relative to `/home/gpu`; transfers also accept absolute Pod paths. A trailing slash on the source copies its contents. Transfers retain destination-only files and exclude virtual environments, common environment files, and key files.

The image provides a normal `/home/gpu` directory on the container disk. Repositories and VS Code files live there. The Network Volume is mounted only at `~/data`. At startup, `~/.codex/AGENTS.md` is created if absent and only describes the remote RunPod context.

## Deploy models

List the downloadable presets with `fastgpu deploy --available`. This works offline.

| Preset | Download | Minimum VRAM | Format |
| --- | --- | --- | --- |
| `qwen3.8-27b` (default) | 16.5 GB | 24 GB | UD-Q4_K_M GGUF |
| `qwen4-35b-a3b` | 32.9 GB | 48 GB | Q4_K_M, three GGUF parts |

```sh
fastgpu deploy qwen3.8-27b
curl http://127.0.0.1:8080/v1/models
fastgpu undeploy
```

Both coding presets default to **131072 tokens** with Flash Attention and a Q8_0 KV cache. The worker checks the effective context. A smaller context fails the readiness check. VRAM thresholds guide selection, and actual memory use also depends on the GPU and runtime.

`deploy` uses the single Pod managed by this profile. **It can create a paid small Pod if the account has none.** For Qwen4, select a 48 GB or larger GPU before deployment if the small price band has insufficient capacity. Preset files persist in `~/data/llama.cpp-models` and Hugging Face Hub downloads in `~/data/hf_models`.

If a connection drops, run `fastgpu deploy --reconnect` to reopen the tunnel without restarting inference. For custom GGUF files on a running Pod, use the following commands.

```sh
fastgpu push ./custom.gguf models
fastgpu deploy models/custom.gguf --name custom --context 4096
```

`undeploy` stops inference and closes the tunnel, keeping the Pod and its compute charges running.

## Inspect and finish

```sh
fastgpu status
fastgpu balance
fastgpu pull YOUR_REPO/outputs/ ./outputs
fastgpu down
```

`status` distinguishes managed and other Pods, estimates compute spending since startup, and checks SSH and the local model API. Use `--json` for the account and profile snapshot. `balance` shows the available RunPod account credit in USD as `balance_usd`.

**`down --all` also deletes unrelated standalone Pods in this account.** RunPod requires cluster member Pods to be removed through their parent cluster. Volume storage charges continue after `down`. To permanently delete a detached volume and all its data, use `fastgpu volume delete ID_OR_NAME --confirm VOLUME_ID`.

## Commands

`init`, `config`, `venv`, `volume list|create|delete`, `up`, `down`, `run`, `clone`, `shell`, `code`, `push`, `pull`, `deploy`, `undeploy`, `balance`, `status`.

See the [complete manual](docs/manual.md) for flags, environment syntax, automation, and troubleshooting, and [design decisions](DESIGN.md) for architecture.

## Build and validate

The client and image use worker protocol version **0.6.0**. The npm release workflow tests and publishes the matching Docker image before publishing the CLI. Rebuild custom images when updating the worker. Older workers are incompatible with this release.

```sh
make test
make test-npm
make image
make test-image
```

To install an npm package built from this checkout:

```sh
make npm-package
npm install -g ./dist/fastgpu-0.6.0.tgz
```

Use the filename printed by `make npm-package` if the package version changes. Updating the client does not publish an image or update an existing Pod. Back up files with `pull`, run `down`, select the rebuilt image with `init --image TAG`, then run `up`.

## License

[GNU General Public License v3.0](LICENSE), GPL-3.0-only.
