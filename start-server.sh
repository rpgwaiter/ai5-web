#!/usr/bin/env bash
# Start YU-NO Web Engine development server
# Uses nix develop shell to provide node/npm

export PATH="/nix/var/nix/profiles/per-user/root/profile/bin:$PATH"
cd "$(dirname "$0")/frontend"

nix develop --command bash -c "npm start"
