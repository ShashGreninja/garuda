#!/usr/bin/env bash
# Every offline test tier on a Linux machine, the same steps as .github/workflows/tests.yml.
#
#   scripts/test-all-linux.sh            # everything
#   JOBS=2 scripts/test-all-linux.sh     # fewer parallel compile jobs (less memory)
#   SKIP_E2E=1 scripts/test-all-linux.sh # skip the wallet's agent e2e test (needs port 8545 free)
#
# Needs: git, curl, a C compiler (build-essential), Rust (rustup, with rustfmt and clippy),
# Foundry (cast, anvil, forge), uv, node 18+, tesseract-ocr. Run it from anywhere in the repo.
# Logs go to test-logs/<time>/, one file per step; the summary at the end says which failed.
set -uo pipefail

REPO=$(cd "$(dirname "$0")/.." && pwd)
cd "$REPO"
STAMP=$(date +%Y%m%d-%H%M%S)
LOGS=$REPO/test-logs/$STAMP
mkdir -p "$LOGS"
JOBS=${JOBS:-$(( $(nproc) > 2 ? $(nproc) / 2 : 1 ))}
export CARGO_BUILD_JOBS=$JOBS TEST_REQUIRE_TOOLS=1 CARGO_TERM_COLOR=never

declare -a RESULTS=()
FAILED=0

step() { # step <name> <command...>
  local name=$1; shift
  local log="$LOGS/$name.log"
  printf '%-34s ' "$name"
  local start=$SECONDS
  if "$@" >"$log" 2>&1; then
    echo "ok   ($(( SECONDS - start )) s)"
    RESULTS+=("ok    $name")
  else
    echo "FAIL ($(( SECONDS - start )) s)  see $log"
    tail -n 25 "$log" | sed 's/^/    /'
    RESULTS+=("FAIL  $name  ($log)")
    FAILED=1
  fi
}

need() {
  local missing=()
  for c in git cargo rustfmt cast anvil forge uv node tesseract python3 curl; do
    command -v "$c" >/dev/null || missing+=("$c")
  done
  cargo clippy --version >/dev/null 2>&1 || missing+=("clippy (rustup component add clippy)")
  if ((${#missing[@]})); then
    echo "Missing tools: ${missing[*]}"
    echo "Install hints:"
    echo "  Rust:    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh && rustup component add rustfmt clippy"
    echo "  Foundry: curl -L https://foundry.paradigm.xyz | bash && foundryup"
    echo "  uv:      curl -LsSf https://astral.sh/uv/install.sh | sh"
    echo "  apt:     sudo apt-get install -y build-essential pkg-config tesseract-ocr nodejs"
    exit 1
  fi
  local abi
  abi=$(python3 -c 'import ctypes,os;l=ctypes.CDLL(None,use_errno=True);print(max(l.syscall(444,None,0,1),0))' 2>/dev/null || echo 0)
  echo "Landlock ABI on this kernel: $abi (the sandbox tests want 4 or more; 0 means none)"
  if (( abi < 1 )); then
    echo "  No Landlock: the wallet refuses to run the pipeline unsandboxed; WALLET_ALLOW_UNSANDBOXED=1 is set for this run."
    export WALLET_ALLOW_UNSANDBOXED=1
  fi
  echo "Branch: $(git rev-parse --abbrev-ref HEAD) at $(git rev-parse --short HEAD); compile jobs: $JOBS; logs: $LOGS"
  echo
}

need

# --- Python side ---------------------------------------------------------------------------
step py-sync              uv sync --extra cpu
step py-chromium          uv run playwright install --with-deps chromium
step py-injection-model   uv run python -m pipeline.injection.download
step rust-build-engine    bash -c 'cd policy-engine && cargo build -p policy-engine'
step py-tests             uv run pytest -rs
step py-test-index        uv run scripts/test_index.py --check

# --- Extension -----------------------------------------------------------------------------
step js-extension         bash -c 'node --test extension/tests/*.test.js'

# --- Rust workspace (engine, proto, wallet) ------------------------------------------------
step rust-fmt             bash -c 'cd policy-engine && cargo fmt --all --check'
step rust-clippy          bash -c 'cd policy-engine && cargo clippy --workspace --all-targets -- -D warnings'
if [[ ${SKIP_E2E:-0} == 1 ]]; then
  step rust-tests         bash -c 'cd policy-engine && cargo test --workspace -- --skip e2e'
else
  if (exec 3<>/dev/tcp/127.0.0.1/8545) 2>/dev/null; then
    echo "Something already listens on 127.0.0.1:8545 (a running demo?): stop it, or run with SKIP_E2E=1."
  fi
  step rust-tests         bash -c 'cd policy-engine && cargo test --workspace'
fi

# --- Rust bridge (wallet-host, its own workspace) ------------------------------------------
step bridge-fmt           bash -c 'cd policy-engine && cargo fmt --all --check --manifest-path bridge/Cargo.toml'
step bridge-clippy        bash -c 'cd policy-engine && cargo clippy --manifest-path bridge/Cargo.toml --all-targets -- -D warnings'
step bridge-tests         bash -c 'cd policy-engine && cargo test --manifest-path bridge/Cargo.toml'

# --- Contracts -----------------------------------------------------------------------------
step solidity             bash -c 'cd policy-engine/contracts && forge test'

echo
echo "Summary ($LOGS):"
printf '  %s\n' "${RESULTS[@]}"
{
  echo "branch $(git rev-parse --abbrev-ref HEAD) $(git rev-parse HEAD)"
  echo "kernel $(uname -r)"
  printf '%s\n' "${RESULTS[@]}"
} >"$LOGS/SUMMARY.txt"
if ((FAILED)); then
  echo "Some steps failed. Send back the whole folder: tar czf test-logs-$STAMP.tgz -C test-logs $STAMP"
  exit 1
fi
echo "Everything passed."
