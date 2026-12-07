<img src="logo/fastgpu-logo.svg" alt="fastgpu logo" width="420">

A Rust CLI for using a RunPod GPU as a remote development environment: persistent projects and models, SSH, local VS Code, file transfers, and inference through **llama.cpp, Ollama, or vLLM**.

Run your own training scripts on the Pod, keep outputs on a Network Volume, and serve a saved model through an SSH tunnel on localhost. You control when compute starts and stops.

## Requirements

- Linux; the supplied npm package and GPU image target x86-64.
- OpenSSH client and rsync for remote operations.
- A RunPod account, API credentials, and a Network Volume in a data center with compatible GPU capacity.
- Rust 1.91+, Cargo, a C toolchain, and make to build from source.
- Node.js 22.15+ within the 22.x series, or Node.js 24+, for npm installation. The package requires glibc.
- Optional: VS Code with Remote - SSH. Docker is needed only to build images or use the containerized build workflow.

## Install

Install the public npm package:

```sh
npm install -g fastgpu
fastgpu --version
fastgpu --help
```

Update to the latest npm release with `npm install -g fastgpu@latest`. The package includes a precompiled Linux x64 executable, so installation needs Node.js but no Rust compiler. Published builds use Debian Bookworm (glibc 2.36); macOS, Windows, ARM64, and Alpine/musl are not supported.

To build from a [source checkout](https://github.com/opertifelipe/fastgpu):

```sh
make install
export PATH="$HOME/.local/bin:$PATH"
```

The native executable goes to `~/.local/bin/fastgpu` and needs no Node runtime.

To build and install the npm package locally, run from the repository root:

```sh
make npm-package
npm install -g ./dist/fastgpu-0.4.8.tgz
```

Repeat these commands after local changes to update your installation without publishing to npm or increasing the package version. If the package version changes, use the `.tgz` filename printed by `make npm-package`.

If you have both installations, `command -v fastgpu` shows which one your shell runs. Running `fastgpu` without arguments prints the logo and help; it does not start compute. See [installation details](docs/manual.md#installation).

## First environment

Supply a RunPod API key through `RUNPOD_API_KEY`, or configure runpodctl's `~/.runpod/config.toml`. To enter a key without putting its value in Bash history:

```bash
read -rs -p 'RunPod API key: ' RUNPOD_API_KEY
printf '\n'
export RUNPOD_API_KEY
```

Then select your existing storage and inspect the startup plan:

```sh
fastgpu volumes list
fastgpu init --volume ID_OR_NAME
fastgpu up --small --dry-run
```

Replace `ID_OR_NAME` with your volume's ID or unique name. If you need new storage, explicitly create it with `fastgpu volumes create workspace --size 50`; this defaults to `EU-RO-1`. Use `fastgpu regions` to list available data centers with storage tiers and GPU availability, and `--datacenter DATA_CENTER_ID` to choose another location. Storage is paid independently of compute.

Start the environment when the plan is suitable:

```sh
fastgpu up --small --max-price 1.50
fastgpu doctor --remote
fastgpu shell
```

`small` selects the cheapest compatible offer below $1.50/hour. Other size bands and exact selection rules are in the [CLI reference](docs/manual.md#fastgpu-up). Availability depends on the volume's data center. `--max-price` caps a new Pod's compute rate, not storage charges or total spend.

`up` reuses the selected Pod. It does not change that Pod's image or GPU, download models, or start inference. The first `deploy qwen3.8-27b` downloads and verifies the Qwen preset (approximately 16.5 GB); subsequent deployments reuse the verified file on the Network Volume.

## Persistent files and remote work

The Network Volume is mounted at `/workspace`. The remote home `/home/gpu` points to `/workspace/.gpu/home`; both survive Pod termination.

At startup, the image creates `~/.codex/AGENTS.md` if it is absent, providing global Codex guidance for every project. The English instructions explain the remote RunPod environment and recommend local disk for Python virtual environments, caches, builds, and other disposable files with heavy I/O, while keeping repositories, models, datasets, and important results on the Network Volume. Existing guidance is preserved. Local files must be saved to persistent storage if they need to survive Pod deletion.

| Use | Remote location |
| --- | --- |
| Projects, datasets, training outputs | Your directories under `/home/gpu` or `/workspace` |
| Preset GGUF files | `/workspace/.gpu/models` |
| Hugging Face, PyTorch, and uv caches | `/home/gpu/.cache` |
| Ollama store | `/workspace/.gpu/ollama/models` |
| Inference logs and manifest | `/workspace/.gpu/logs`, `/workspace/.gpu/deployment.json` |
| VS Code Server and remote extensions | `/var/lib/fastgpu/vscode-server` on the Pod's local disk |
| VS Code user data and server/extensions checkpoint | `/workspace/.gpu/vscode/data`, `/workspace/.gpu/vscode/server.tar` |

The image links `~/.vscode-server` to local storage for faster server and extension file access. User settings stay on the Network Volume. Existing installations are migrated automatically on startup, with the original directory preserved under `/workspace/.gpu/vscode/legacy-*/server`. Server and extension files are restored from the checkpoint on a new Pod. A background service updates the archive every 60 seconds when files change; `stop` and `down` also request a checkpoint while SSH is reachable. Abrupt termination can require reinstalling extensions added since the last successful checkpoint. To save one explicitly, run `fastgpu shell fastgpu-vscode backup`.

```sh
fastgpu shell mkdir -p projects/experiment
fastgpu push ./experiment/ home:projects/experiment
fastgpu code home:projects/experiment
fastgpu shell --cwd home:projects/experiment python train.py
fastgpu pull home:checkpoints/ ./local-checkpoints
```

`push` uploads from this computer; `pull` downloads from the Pod. `home:` refers to the persistent home and `vol:` to the volume root. Transfers also accept absolute paths such as `/tmp/job`, whose files are lost when the Pod is deleted. Source directories ending in `/` copy their contents. Transfers may update same-name files but retain destination-only files; common environment/key files and virtual environments are excluded.

Use `fastgpu shell mkdir -p ...` to create directories. There is no separate `fastgpu mkdir` command. For long training sessions, use [tmux and persistent project environments](docs/manual.md#remote-project-workflow).

## Serve a model

Use the included Qwen preset:

```sh
fastgpu deploy qwen3.8-27b --context 16384
curl http://127.0.0.1:8080/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"qwen3.8-27b","messages":[{"role":"user","content":"Hello!"}],"max_tokens":128}'
```

`deploy` creates a `small` Pod if none is selected, prepares the model, starts inference, waits for readiness, and opens the tunnel. The explicit context above matches the live Qwen validation; the profile default is 131,072 tokens, which is not a guarantee that every model fits every eligible GPU.

Qwen4-35B-A3B is also available as a Q4_K_M preset for llama.cpp:

```sh
fastgpu deploy qwen4-35b-a3b --context 16384
```

This preset downloads and verifies three GGUF parts (about 32.9 GB total). It requires a workspace image rebuilt with llama.cpp b12969 or newer; existing Pods keep their installed image. GPU memory and performance at this context have not been validated yet.

This release uses worker 0.3.1. Replace older Pods using the image upgrade procedure below before deploying models with the updated client.

To serve your own files, copy them to the volume first:

```sh
fastgpu push ./my-model.gguf vol:models
fastgpu deploy vol:models/my-model.gguf --name my-model --context 4096
fastgpu deploy vol:models/my-model.gguf --engine ollama --name my-model --context 4096
fastgpu deploy home:checkpoints/experiment --engine vllm --name my-model --context 4096
```

llama.cpp requires GGUF. vLLM also supports compatible checkpoints and Hugging Face IDs; Ollama imports compatible models into its own persistent store. Engine compatibility and VRAM requirements vary. Only one managed inference service runs at a time; changing the model or engine replaces it.

`fastgpu model available` lists downloadable presets with their filenames and sizes, without needing a Pod or RunPod credentials. `fastgpu model list` lists installed GGUFs and their deploy targets. `fastgpu model pull qwen4-35b-a3b` downloads the Qwen4 preset without starting inference. See [model management and deployment](docs/manual.md#models-and-inference) for every option, tokenizer requirements, Modelfiles, and model verification.

## Inspect and finish

```sh
fastgpu status
fastgpu info --live
fastgpu connect
fastgpu cost
fastgpu balance
fastgpu logs
fastgpu undeploy
fastgpu down
```

`status` reports the selected Pod; `info --live` adds hardware and system probes. `connect` prints connection commands without executing them. `cost` reports an hourly compute rate and creation time, not accumulated charges.

`balance` shows the available RunPod account credit in USD as JSON (`balance_usd`). It requires API credentials and works without a selected Pod.

`undeploy` stops inference and closes its tunnel while leaving compute running. `stop` requests a stopped Pod that `up` can attempt to resume. **`down` deletes the managed Pod and its container disk, retaining the Network Volume.** Storage remains billable. Closing SSH, VS Code, or a tunnel does not terminate compute.

After an uncertain creation, inspect `fastgpu recover` and `fastgpu pods` before retrying. [Recovery and troubleshooting](docs/manual.md#troubleshooting) explain how to avoid creating duplicate resources.

## Image upgrades

The default image reference is `felipeoperti/fastgpu-workspace:latest`. Every `fastgpu init` resets the saved image to `latest` unless you explicitly pass `--image TAG_OR_DIGEST`. Save work on persistent storage, run `fastgpu down`, run `fastgpu init`, and create a new Pod to use the image published under that tag. Updating the local binary alone does not update the remote worker or publish a Docker image.

See [the image reference and validated digest](docs/manual.md#container-image) for reproducible selection and custom builds.

To build, test, and publish the current Docker image manually:

```sh
make image
make test-image
docker login
docker push felipeoperti/fastgpu-workspace:latest
```

`make image` defaults to `latest`; override `IMAGE` to use another tag. `make test-image` checks the worker version and starts the container with a temporary volume, without a GPU or RunPod resources. Publishing this image is separate from installing the client locally.

## Automation and AI agents

Use the global `--json` flag for a single result envelope on stdout, including failures. Structured results are in `data`; command text and remote stdout are in `output`. Errors include a stable `error.code` and the process `error.exit_code`. JSON mode never prompts and requires an explicit command for `shell`.

```sh
fastgpu --json config
fastgpu --json up --small --dry-run --volume VOLUME_ID --max-price 1.50
fastgpu --json --timeout 1800 up --small --volume VOLUME_ID --max-price 1.50
fastgpu --json --timeout 120 shell --cwd home:projects/experiment python evaluate.py
fastgpu --json status
```

JSON mode reports a running heartbeat every 15 seconds on stderr alongside diagnostics. Use `--progress` to enable elapsed-time messages in normal mode. `--timeout SECONDS` bounds the whole local operation; timeouts and interruptions can leave compute or remote jobs running. Inspect `status`, `pods`, and `recover` before retrying. Release compute explicitly with `down` when authorized; `undeploy` only stops inference.

These client features ship in npm 0.4.0 and remain compatible with the 0.3.0 worker image. `connect --json` now uses the common envelope; read its connection fields from `data`. See the [automation contract and error codes](docs/manual.md#automation-and-ai-agents).

## Documentation and development

- [Complete CLI reference](docs/manual.md): all commands, flags, defaults, storage, recovery, and validation limits.
- [From zero to fastgpu](docs/how-to.md): Rust foundations, implementation walkthrough, SSH tunnels, npm packaging, and public releases.
- [Design decisions](DESIGN.md): architecture and project boundaries.

```sh
cargo run --locked -- --help
make test
make test-npm
```

`make test` runs formatting checks, Rust tests, and Clippy. `make test-npm` validates the launcher and offline archive installation. Tests use local fixtures; live GPU validation is described separately in the manual. Training orchestration, model conversion, continuous synchronization, S3 transfers, and automatic shutdown are outside the current CLI.

## npm releases

Every push to `main` runs [Publish npm and Docker](https://github.com/opertifelipe/fastgpu/blob/main/.github/workflows/publish-npm.yml): Rust checks, a Debian Bookworm CLI build, npm installation tests, and a full workspace image build and startup test. The workflow publishes the Docker image as `latest` and `sha-COMMIT` and checks public registry access before publishing npm with provenance. An image failure stops the npm release. Runs are queued; each new source commit receives a new npm version. Re-running the latest published commit skips publication.

When installed through npm, `fastgpu --version` (or `-V`) reports the installed npm package version. The internal CLI/worker version is recorded in `package.json` under `fastgpu.cliVersion`. Packaging updates keep the existing worker compatible. Changes requiring a new worker must explicitly update Cargo, `fastgpu.cliVersion`, and the Docker image together. The package includes the matching project sources, lockfile, build scripts, and license.

The npm trusted publisher must authorize GitHub repository `opertifelipe/fastgpu`, workflow `publish-npm.yml`, with direct publishing enabled and no environment name. No npm token is stored in GitHub. Docker publication requires the `DOCKERHUB_TOKEN` repository secret containing a Docker Hub access token with read/write permission for the image owner, `felipeoperti`. See the [release workflow guide](docs/how-to.md#31-publishing-a-public-release).

## Uninstall

If you want to release a managed Pod, run `fastgpu down` before uninstalling. Remove the installation you used:

```sh
npm uninstall -g fastgpu
# For the native make install location:
rm "$HOME/.local/bin/fastgpu"
```

Uninstalling does not remove the profile, SSH keys, volumes, or remote resources. Keep the profile to manage any environment that remains.

## License

[GNU General Public License v3.0](LICENSE), GPL-3.0-only.
