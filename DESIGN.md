# Design decisions

## Goal

`fastgpu` makes one disposable RunPod GPU Pod feel like an extension of the local computer. Users keep direct control of creation and destruction, run their own training tools, and deploy model inference through localhost.

## Storage and lifecycle

The Pod has a 200 GB container disk by default, configurable with `up --disk GB`. Repositories and editor files live in the disposable home. The selected RunPod Network Volume mounts at `/home/gpu/data`. GGUF presets and the Hugging Face model cache persist in `llama.cpp-models` and `hf_models` there.

`up` lists all account Pods and refuses to create another when any non-terminated Pod exists. This includes stopped Pods and Pods created by other tools. A profile lock serializes local lifecycle operations. An uncertain creation blocks retries until `down` reconciles the account. `down` requests deletion for every account Pod, attempts the remaining deletions after a failure, waits for termination, and clears local state only on success.

## Configuration and access

`init` configures the image and SSH identity and opens a private environment file in Vim. `venv` edits the same file. Values are parsed as literal assignments, sent at creation, and exported for SSH sessions. Config and status output omit their values.

OpenSSH and rsync provide shell access, VS Code integration, tunnels, and transfers. `clone` authenticates using local Git and transfers a Git bundle to build a checkout in the Pod home. Local credential stores and private keys remain local. The checkout retains the original origin URL.

## Inference

Two downloadable Qwen presets, custom GGUF files, checkpoints, and vLLM Hugging Face IDs remain supported. llama.cpp, Ollama, and vLLM share one managed service on remote port 8080. Deployment prepares models, validates files, starts inference, waits for readiness, and establishes the localhost tunnel. `undeploy` stops inference without destroying the Pod.

## Implementation

Rust supplies the local CLI and the matching image worker. Clap defines the public commands, Serde handles configuration and manifests, Reqwest handles RunPod HTTP requests, and Tokio coordinates processes and waits. The worker is an internal image protocol, hidden from normal command help. Client and worker versions must match.

GPU selection searches compatible On-Demand NVIDIA offers in the selected volume's data center. Size bands and compute price caps are preserved. See the [manual](docs/manual.md) for the interface.
