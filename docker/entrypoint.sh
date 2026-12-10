#!/usr/bin/env bash
set -euo pipefail
umask 022
test -n "${PUBLIC_KEY:-}" || { echo 'PUBLIC_KEY is missing' >&2; exit 1; }

data=/home/gpu/data
mountpoint -q "$data" || { echo "Network Volume is not mounted at $data" >&2; exit 1; }
for dir in "$data" "$data/llama.cpp-models" "$data/hf_models"; do
    [[ ! -L "$dir" ]] || { echo "Expected a directory at $dir" >&2; exit 1; }
    mkdir -p -- "$dir"
    # Some Network Volumes map ownership but already allow the Pod user to write.
    if ! runuser -u gpu -- test -w "$dir"; then
        chown --no-dereference gpu:gpu "$dir"
        runuser -u gpu -- test -w "$dir"
    fi
done
state=/home/gpu/.gpu
install -d -o gpu -g gpu /home/gpu "$state" "$state/logs" "$state/ollama" /home/gpu/.cache
if [[ ! -f /home/gpu/.profile ]]; then
    install -o gpu -g gpu -m 644 /etc/skel/.profile /home/gpu/.profile
    install -o gpu -g gpu -m 644 /etc/skel/.bashrc /home/gpu/.bashrc
fi
install -d -m 755 /etc/ssh/authorized_keys
printf '%s\n' "$PUBLIC_KEY" > /etc/ssh/authorized_keys/gpu
chmod 644 /etc/ssh/authorized_keys/gpu
cat > /etc/profile.d/gpu.sh <<'PROFILE'
export PATH=/opt/vllm/bin:/opt/llama:/usr/local/bin:$PATH
export LD_LIBRARY_PATH=/opt/llama:/usr/local/cuda/lib64${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
PROFILE
# SSH sessions do not automatically inherit the container's environment.
# Quote values as shell literals so tokens and special characters survive unchanged.
install -d -o gpu -g gpu -m 700 /home/gpu/.ssh
install -o root -g gpu -m 640 /dev/null /etc/profile.d/gpu-env.sh
install -o gpu -g gpu -m 600 /dev/null /home/gpu/.ssh/environment
python3 - <<'PY'
import os
import re
import shlex
excluded = {'PUBLIC_KEY', 'HOME', 'USER', 'LOGNAME', 'SHELL', 'PWD', 'OLDPWD', 'SHLVL', '_'}
with open('/etc/profile.d/gpu-env.sh', 'w') as stream, open('/home/gpu/.ssh/environment', 'w') as ssh:
    for key, value in sorted(os.environ.items()):
        if re.fullmatch(r'[A-Za-z_][A-Za-z0-9_]*', key) and key not in excluded:
            stream.write(f'export {key}={shlex.quote(value)}\n')
            if '\n' not in value:
                ssh.write(f'{key}={value}\n')
PY
install -d -o gpu -g gpu -m 700 /run/gpu /home/gpu/.codex
if [[ ! -e /home/gpu/.codex/AGENTS.md && ! -L /home/gpu/.codex/AGENTS.md ]]; then
    install -o gpu -g gpu -m 644 /opt/gpu/codex-AGENTS.md /home/gpu/.codex/AGENTS.md
fi
install -d -m 755 /run/sshd
install -d -m 700 /etc/ssh/gpu-hostkeys
local_key=/etc/ssh/gpu-hostkeys/ssh_host_ed25519_key
if [[ ! -f "$local_key" ]]; then
    ssh-keygen -q -t ed25519 -N '' -f "$local_key"
fi
cat > /etc/ssh/sshd_config.d/gpu.conf <<'SSH'
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin no
PubkeyAuthentication yes
PermitUserEnvironment yes
AuthorizedKeysFile /etc/ssh/authorized_keys/%u
AllowUsers gpu
AllowTcpForwarding yes
SSH
printf 'HostKey %s\n' "$local_key" >> /etc/ssh/sshd_config.d/gpu.conf
touch /run/gpu/ready
exec /usr/bin/supervisord -n -c /etc/supervisor/supervisord.conf
