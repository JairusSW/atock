#!/usr/bin/env bash
set -euo pipefail

if [ $# -lt 1 ]; then
    echo "usage: $0 <ssh-target> [host-name]"
    echo "example: $0 root@remote remote"
    exit 2
fi

TARGET="$1"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
REMOTE_SRC="/tmp/atock-build"

echo "==> Syncing source to $TARGET:$REMOTE_SRC"
rsync -az --delete \
    --exclude '/target' \
    --exclude '/macos' \
    --exclude '/.git' \
    "$ROOT/" "$TARGET:$REMOTE_SRC/"

echo "==> Building release binaries on $TARGET"
ssh "$TARGET" '
    set -euo pipefail
    export PATH="$HOME/.cargo/bin:/root/.cargo/bin:/usr/local/bin:/usr/bin:/bin"
    cd /tmp/atock-build
    cargo build --release -p atock -p atockd
    install -m 755 target/release/atock /usr/local/bin/atock
    install -m 755 target/release/atockd /usr/local/bin/atockd
    if pkg-config --exists dbus-1 2>/dev/null; then
        cargo build --release -p atock-tray
        install -m 755 target/release/atock-tray /usr/local/bin/atock-tray
    fi
'

echo "==> Installing systemd unit on $TARGET"
ssh "$TARGET" '
    set -euo pipefail
    cat > /etc/systemd/system/atockd.service <<EOF
[Unit]
Description=atock task and lock orchestration daemon
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
ExecStart=/usr/local/bin/atockd
Restart=always
RestartSec=2
Environment=PATH=/usr/local/bin:/usr/bin:/bin:/root/.cargo/bin

[Install]
WantedBy=multi-user.target
EOF
    systemctl daemon-reload
    systemctl enable --now atockd.service
    systemctl restart atockd.service
    systemctl --no-pager status atockd.service | head -n 12
'

echo "==> Deployed atock + atockd + atock-tray to $TARGET"
