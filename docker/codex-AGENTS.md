# RunPod GPU workspace

- You are running inside a remote RunPod GPU Pod managed by fastgpu. The user connects remotely through SSH or VS Code. Commands and paths refer to this Pod, not the user's local computer.
- A persistent Network Volume is mounted at `/workspace`. The home directory `/home/gpu` points to `/workspace/.gpu/home`, so files under `~` also use the Network Volume.
- Use the Network Volume for repository source code, models, datasets, checkpoints, and other data that must survive Pod deletion.
- The Network Volume can be slower than the Pod's local disk, especially for many small files or frequent reads and writes. Avoid using it for disposable, I/O-intensive working files.
- Put Python virtual environments on local disk, for example `/tmp/<project>/.venv`, rather than inside a repository on the volume. Recreate them from the project's dependency files when needed. For uv projects, set `UV_PROJECT_ENVIRONMENT` to the local environment path.
- Prefer local disk for dependency caches, build outputs, temporary files, and intermediate data that can be regenerated. Use project or command-specific settings such as `UV_CACHE_DIR`, `PIP_CACHE_DIR`, or `CARGO_TARGET_DIR` when appropriate; some image defaults point to the persistent home.
- Paths such as `/tmp` use the Pod's local, ephemeral disk. Check available disk space before staging large files. Local files are lost when the Pod is deleted; copy unique results and any locally edited source back to the Network Volume before they are needed elsewhere or the Pod is terminated.
- Do not move or delete existing persistent user data just to improve I/O. Ask the user when unsure where to store data or whether it needs to persist.
