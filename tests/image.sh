#!/usr/bin/env bash
set -euo pipefail

image=${1:-felipeoperti/fastgpu-workspace:latest}
container=
volume=$(docker volume create)
cleanup() {
    if [[ -n "$container" ]]; then docker rm -f "$container" >/dev/null; fi
    docker volume rm "$volume" >/dev/null
}
trap cleanup EXIT

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
[[ "$(docker run --rm --entrypoint fastgpu "$image" --version)" == "fastgpu version $version" ]]
docker run --rm --entrypoint sh "$image" -ec 'test -z "$(find /etc/ssh -type f -name "*_key" -print -quit)"'
docker run --rm --entrypoint sh "$image" -ec 'test "$(getent shadow gpu | cut -d: -f2)" = "*"'
if docker run --rm --network none -e 'PUBLIC_KEY=smoke-test' "$image"; then
    echo 'Image started without its required model volume' >&2
    exit 1
fi
start() {
    container=$(docker run -d --network none --mount "type=volume,source=$volume,target=/home/gpu/data" \
        --env 'PUBLIC_KEY=ssh-ed25519 smoke-test' \
        --env 'POD_TEST_VALUE=literal $value with spaces and "quotes"' \
        --env "POD_QUOTE=it's literal" "$image")
    [[ "$(docker inspect --format '{{len .Mounts}}' "$container")" == 1 ]]
    for attempt in {1..30}; do
        if docker exec "$container" test -f /run/gpu/ready; then return; fi
        if [[ "$(docker inspect --format '{{.State.Running}}' "$container")" != true ]]; then
            docker logs "$container"
            exit 1
        fi
        sleep 1
    done
    docker logs "$container"
    exit 1
}
start
docker exec -i "$container" bash -se <<'CHECK'
test -f /run/gpu/ready
test -d /home/gpu
test ! -L /home/gpu
test "$(stat -c '%a:%U:%G' /etc/profile.d/gpu-env.sh)" = 640:root:gpu
test "$(stat -c '%a:%U:%G' /home/gpu/.ssh/environment)" = 600:gpu:gpu
test -d /home/gpu/data/llama.cpp-models
test -d /home/gpu/data/hf_models
test -d /home/gpu/.gpu/logs
test ! -e /home/gpu/.vscode-server
test -x /opt/llama/llama-server
llama-server --version
! command -v ollama && ! command -v vllm || exit 1
for tool in gh codex uv python; do command -v "$tool" >/dev/null; done
command -v sshd >/dev/null
cat > /run/gpu/verify-env.sh <<'ENV_CHECK'
test "$HOME" = /home/gpu
test "$POD_TEST_VALUE" = 'literal $value with spaces and "quotes"'
test "$POD_QUOTE" = "it's literal"
ENV_CHECK
ssh-keygen -q -t ed25519 -N "" -f /run/gpu/smoke-key
cat /run/gpu/smoke-key.pub >> /etc/ssh/authorized_keys/gpu
for attempt in {1..30}; do
    if ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o BatchMode=yes -o ConnectTimeout=1 -i /run/gpu/smoke-key gpu@127.0.0.1 \
        'exec bash -lc "bash -e /run/gpu/verify-env.sh"'; then
        ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o BatchMode=yes -i /run/gpu/smoke-key gpu@127.0.0.1 \
            'bash -e /run/gpu/verify-env.sh'
        exit 0
    fi
    sleep 1
done
exit 1
CHECK
docker exec --user gpu "$container" bash -elc '
    test "$(sudo -n id -u)" = 0
    cmp /opt/gpu/codex-AGENTS.md /home/gpu/.codex/AGENTS.md
    printf "\nCustom user guidance\n" >> /home/gpu/.codex/AGENTS.md
    touch /home/gpu/smoke-project /home/gpu/data/llama.cpp-models/smoke.gguf
    test "$HF_HUB_CACHE" = /home/gpu/data/hf_models
    mkdir -p "$HF_HUB_CACHE/models--fixture--model/snapshots/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    touch "$HF_HUB_CACHE/models--fixture--model/snapshots/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/config.json"
'
docker restart "$container" >/dev/null
for attempt in {1..30}; do
    if docker exec "$container" test -f /run/gpu/ready; then break; fi
    sleep 1
done
docker exec --user gpu "$container" bash -ec '
    test "$(tail -n 1 /home/gpu/.codex/AGENTS.md)" = "Custom user guidance"
    test -f /home/gpu/smoke-project
'
docker rm -f "$container" >/dev/null
container=
start
docker exec --user gpu "$container" bash -ec '
    test ! -e /home/gpu/smoke-project
    test -f /home/gpu/data/llama.cpp-models/smoke.gguf
    cmp /opt/gpu/codex-AGENTS.md /home/gpu/.codex/AGENTS.md
'
docker exec -i --user gpu "$container" /opt/python/bin/python - <<'PYTHON'
from huggingface_hub import constants, hf_hub_download
from pathlib import Path
path = hf_hub_download("fixture/model", "config.json", revision="a"*40, local_files_only=True)
assert Path(path).is_relative_to("/home/gpu/data/hf_models")
assert not Path(constants.HF_TOKEN_PATH).is_relative_to("/home/gpu/data")
PYTHON
echo 'Verified SSH, disposable home, and model reuse across replacement containers'
