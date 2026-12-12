# Design decisions

## Goal

`fastgpu` makes one disposable RunPod GPU Pod feel like an extension of the local computer. Users keep direct control of creation and destruction, run their own training tools, and deploy model inference through localhost.

## Storage and lifecycle

The Pod has a 200 GB container disk by default, configurable with `up --disk GB`. Repositories and editor files live in the disposable home. The selected RunPod Network Volume mounts at `/home/gpu/data`. GGUF presets and the Hugging Face model cache persist in `llama.cpp-models` and `hf_models` there.

`up` lists all account Pods and refuses to create another when any non-terminated Pod exists. This includes stopped Pods and Pods created by other tools. A profile lock serializes local lifecycle operations. An uncertain creation blocks retries until `down` reconciles the account. `down` requires a managed Pod ID for deletion. Only `down --all` targets unrelated account Pods. Deletion waits for confirmation and retains local state on failure.

## Configuration and access

`init` configures the image and SSH identity and opens a private environment file in Vim. `venv` edits the same file. Values are parsed as literal assignments, sent at creation, and exported for SSH sessions. Config and status output omit their values.

OpenSSH and rsync provide shell access, VS Code integration, tunnels, and transfers. `clone` authenticates using local Git and transfers a Git bundle to build a checkout in the Pod home. Local credential stores and private keys remain local. The checkout retains the original origin URL.

`run` uses the existing Pod. A digest of the local project path keeps independent checkouts separate under `~/runs`. Git supplies ignored paths, rsync applies credential and project exclusions, and SSH runs the quoted command in the matching subdirectory. Remote-only files survive subsequent syncs. No background sync or automatic command retries are involved.

## Inference

One workspace image serves GGUF files through llama.cpp on loopback port 8080. The Qwen presets use Q4 weights, Q8_0 KV caching, one parallel slot and at least 131072 context tokens. Selection enforces nominal VRAM floors of 24 and 48 GB. The worker checks the actual slot context after loading and reuses SHA-256 verification records for unchanged GGUF shards.

The client checks port availability before provisioning. A single remote readiness wait avoids polling over repeated SSH sessions. `deploy --reconnect` checks the running model and restores its tunnel without provisioning or loading a model. `undeploy` stops inference while keeping the Pod.

## Implementation

Rust supplies the local CLI and the matching image worker. Clap defines the public commands, Serde handles configuration and manifests, Reqwest handles RunPod HTTP requests, and Tokio coordinates processes and waits. The worker is an internal image protocol, hidden from normal command help. Client and worker versions must match.

GPU selection searches compatible On-Demand NVIDIA offers in the selected volume's data center. Size bands and compute price caps are preserved. See the [manual](docs/manual.md) for the interface.
