#!/usr/bin/env bash
# Quick smoke test for YU-NO Web Engine setup
# Verifies that the WASM build and frontend are properly set up

set -e

# Add nix to PATH if available
if [ -d "/nix/var/nix/profiles/per-user/root/profile/bin" ]; then
    export PATH="/nix/var/nix/profiles/per-user/root/profile/bin:$PATH"
fi

echo "=== YU-NO Web Engine Setup Test ==="
echo

# Check directory structure
echo "✓ Checking directory structure..."
[ -d "wasm/pkg" ] || { echo "✗ wasm/pkg missing"; exit 1; }
[ -d "frontend" ] || { echo "✗ frontend missing"; exit 1; }
[ -f "frontend/index.html" ] || { echo "✗ frontend/index.html missing"; exit 1; }
[ -f "frontend/main.js" ] || { echo "✗ frontend/main.js missing"; exit 1; }
[ -f "wasm/pkg/yuno_web_bg.wasm" ] || { echo "✗ WASM file missing"; exit 1; }

echo "✓ Directory structure OK"
echo

# Check WASM file size
WASM_SIZE=$(stat -c%s wasm/pkg/yuno_web_bg.wasm 2>/dev/null || stat -f%z wasm/pkg/yuno_web_bg.wasm)
echo "✓ WASM file size: $WASM_SIZE bytes"
if [ "$WASM_SIZE" -lt 10000 ]; then
    echo "⚠ Warning: WASM file seems small (expected > 10KB)"
fi
echo

# Check that native tests pass
echo "✓ Running native tests..."
if nix develop --command bash -c "cargo test -p ai5-core --lib --quiet" > /dev/null 2>&1; then
    echo "✓ Native tests passed"
else
    echo "✗ Native tests failed"
    exit 1
fi
echo

echo "=== All checks passed! ==="
echo
echo "To start the development server:"
echo "  ./start-server.sh"
echo
echo "Then open: http://localhost:8081/index.html"
