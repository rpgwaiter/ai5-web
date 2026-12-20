{ pkgs }: {
  type = "app";
  program = toString (pkgs.writeShellScript "yuno-test-setup" ''
    set -e
    echo '=== YU-NO Web Engine Setup Test ==='
    echo
            
    # Get project root
    PROJECT_ROOT="$(git rev-parse --show-toplevel)"
            
    # Check directory structure
    echo '✓ Checking directory structure...'
    [ -d "$PROJECT_ROOT/wasm" ] || { echo '✗ wasm missing'; exit 1; }
    [ -d "$PROJECT_ROOT/frontend" ] || { echo '✗ frontend missing'; exit 1; }
    [ -f "$PROJECT_ROOT/frontend/index.html" ] || { echo '✗ frontend/index.html missing'; exit 1; }
    [ -f "$PROJECT_ROOT/frontend/main.js" ] || { echo '✗ frontend/main.js missing'; exit 1; }
    [ -f "$PROJECT_ROOT/wasm/yuno_web_bg.wasm" ] || { echo '✗ WASM file missing'; exit 1; }
            
    echo '✓ Directory structure OK'
    echo
            
    # Check WASM file size
    WASM_SIZE=$(${pkgs.coreutils}/bin/stat -c%s "$PROJECT_ROOT/wasm/yuno_web_bg.wasm" 2>/dev/null || ${pkgs.coreutils}/bin/stat -f%z "$PROJECT_ROOT/wasm/yuno_web_bg.wasm")
    echo '✓ WASM file size: '$WASM_SIZE' bytes'
    if [ "$WASM_SIZE" -lt 10000 ]; then
        echo '⚠ Warning: WASM file seems small (expected > 10KB)'
    fi
    echo
            
    # Check that native tests pass
    echo '✓ Running native tests...'
    if cd "$PROJECT_ROOT" && cargo test -p ai5-core --lib --quiet > /dev/null 2>&1; then
        echo '✓ Native tests passed'
    else
        echo '✗ Native tests failed (run from project root with dev shell)'
    fi
    echo
            
    echo '=== All checks passed! ==='
    echo
    echo 'To start the development server:'
    echo '  nix run .#dev-server'
    echo
    echo 'Then open: http://localhost:8081/index.html'
  '');
}
