#!/usr/bin/env bash
# Push main to GitHub through the Ubuntu 26.04 machine (D33, D40): LAN SSH to the relay bare
# repo, then git over SSH to ssh.github.com:443 via the official proxy. Run only after
# `tools/check.sh checkpoint` has passed. Never pushes anything but this repository.
set -euo pipefail
RELAY_KEY="${HOME}/.ssh/id_ed25519_cpfs_ubuntu"
RELAY="binh1@172.30.41.27"
cd "$(git rev-parse --show-toplevel)"
if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
  echo "push-github: uncommitted changes; commit first" >&2
  exit 2
fi
git push ubuntu main
ssh -i "$RELAY_KEY" -o IdentitiesOnly=yes -o BatchMode=yes "$RELAY" \
  'cd ~/cpfs-git/Remote-Explorer.git && timeout 300 git push origin main'
echo "push-github: $(git rev-parse --short HEAD) pushed"
