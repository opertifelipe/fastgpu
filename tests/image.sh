#!/usr/bin/env bash
set -euo pipefail

image=${1:-felipeoperti/fastgpu-workspace:latest}
volume=$(docker volume create)
container=
cleanup() {
    if [[ -n "$container" ]]; then docker rm -f "$container" >/dev/null; fi
    docker volume rm "$volume" >/dev/null
}
trap cleanup EXIT

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
[[ "$(docker run --rm --entrypoint fastgpu "$image" --version)" == "fastgpu version $version" ]]
docker run --rm --network none --entrypoint /usr/bin/python3 \
    --mount "type=bind,src=$PWD/tests/vscode_test.py,dst=/vscode_test.py,readonly" \
    "$image" /vscode_test.py
start() {
    container=$(docker run -d --network none \
        --mount "type=volume,src=$volume,dst=/workspace" \
        --env 'PUBLIC_KEY=ssh-ed25519 smoke-test' "$image")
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
docker exec "$container" bash -ec '
    test -f /run/gpu/ready
    test "$(readlink -f /home/gpu)" = /workspace/.gpu/home
    test -d /home/gpu/.cache
    test "$(readlink -f /home/gpu/.vscode-server)" = /var/lib/fastgpu/vscode-server
    test "$(readlink -f /home/gpu/.vscode-server/data)" = /workspace/.gpu/vscode/data
    test "$(findmnt -n -T /home/gpu/.vscode-server -o TARGET)" = /
    for directory in progetti checkpoints datasets; do
        test ! -e "/home/gpu/$directory"
    done
    test -x /opt/llama/llama-server
    command -v ollama >/dev/null
    command -v sshd >/dev/null
'
docker exec --user gpu "$container" bash -ec '
    test "$(sudo -n id -u)" = 0
    cmp /opt/gpu/codex-AGENTS.md /home/gpu/.codex/AGENTS.md
    printf "\nCustom user guidance\n" >> /home/gpu/.codex/AGENTS.md
    mkdir -p /home/gpu/.vscode-server/extensions/smoke-test /home/gpu/.vscode-server/data/User
    printf extension > /home/gpu/.vscode-server/extensions/smoke-test/asset
    printf settings > /home/gpu/.vscode-server/data/User/settings.json
    fastgpu-vscode backup
'
docker stop --time 120 "$container" >/dev/null
docker rm "$container" >/dev/null
container=
start
docker exec --user gpu "$container" bash -ec '
    test "$(tail -n 1 /home/gpu/.codex/AGENTS.md)" = "Custom user guidance"
    test "$(cat /home/gpu/.vscode-server/extensions/smoke-test/asset)" = extension
    test "$(cat /home/gpu/.vscode-server/data/User/settings.json)" = settings
'
echo 'Workspace image version, startup, Codex guidance, and VS Code restore verified'
