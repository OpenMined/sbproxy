#!/usr/bin/env bash

# Run 3 sbproxy instances for local testing
#
# SEQURE CONFIGURATION:
#   Set SEQURE_PORT_BASE=8000 when running Sequre to match sbproxy's sequre_base_port
#   For local testing (all parties on same machine), each Sequre instance needs
#   different ports. See run_sequre_with_proxies.sh for the full setup.
#
# Connection direction follows Sequre's rule: lower PID listens, higher PID connects
# sbproxy inverts this: if Sequre listens, sbproxy connects (and vice versa)
#
# Party 0 (lowest PID): Sequre-0 LISTENS for all others
#   → sbproxy-0 CONNECTS to Sequre-0 at ports 8001 (CP1), 8002 (CP2)
#
# Party 1: Sequre-1 CONNECTS to CP0, LISTENS for CP2
#   → sbproxy-1 LISTENS on 9010 (for Sequre-1→CP0), CONNECTS to Sequre-1 at 8003 (CP2)
#
# Party 2 (highest PID): Sequre-2 CONNECTS to all others
#   → sbproxy-2 LISTENS on 9020 (for Sequre-2→CP0), 9021 (for Sequre-2→CP1)

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SBPROXY="${SCRIPT_DIR}/target/release/sbproxy"
DATA_DIR="${SCRIPT_DIR}/../sandbox/mpc_messages"

# Colors
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m'

log() { echo -e "${BLUE}[sbproxy]${NC} $1"; }

# Check if sbproxy is built
if [ ! -f "$SBPROXY" ]; then
    log "Building sbproxy..."
    cd "$SCRIPT_DIR" && cargo build --release
fi

# Clean up previous run
rm -rf "$DATA_DIR"
mkdir -p "$DATA_DIR"

# Create channel directories
for from in 0 1 2; do
    for to in 0 1 2; do
        if [ "$from" != "$to" ]; then
            mkdir -p "${DATA_DIR}/${from}_to_${to}"
        fi
    done
done

log "Starting 3 sbproxy instances (local test mode with separate port ranges)..."

# Party 0: Connects to Sequre-0 at 8001, 8002 (Sequre-0 uses SEQURE_PORT_BASE=8000)
$SBPROXY --pid 0 --parties 3 --data-dir "$DATA_DIR" --base-port 9000 --sequre-base-port 8000 &
PID0=$!
log "Started sbproxy-0 (PID: $PID0) → connects to Sequre-0 at 8001, 8002"

# Party 1:
#   - Listens on 9001 (for Sequre-1 connecting to "CP0")
#   - Connects to Sequre-1 at 9003 (where Sequre-1 listens for CP2)
# Sequre-1 should use SEQURE_PORT_BASE=9000
$SBPROXY --pid 1 --parties 3 --data-dir "$DATA_DIR" --base-port 9000 --sequre-base-port 9000 &
PID1=$!
log "Started sbproxy-1 (PID: $PID1) → listens 9001, connects to Sequre-1 at 9003"

# Party 2:
#   - Listens on 10001, 10002 (for Sequre-2 connecting to "CP0" and "CP1")
# Sequre-2 should use SEQURE_PORT_BASE=10000
$SBPROXY --pid 2 --parties 3 --data-dir "$DATA_DIR" --base-port 10000 --sequre-base-port 10000 &
PID2=$!
log "Started sbproxy-2 (PID: $PID2) → listens 10001, 10002"

echo ""
log "${GREEN}All proxies started!${NC}"
echo ""
echo "Port mapping (Sequre→sbproxy→files→sbproxy→Sequre):"
echo "  CP0 ↔ CP1: Sequre-0:8001 → sbproxy-0 ←files→ sbproxy-1:9001 ← Sequre-1"
echo "  CP0 ↔ CP2: Sequre-0:8002 → sbproxy-0 ←files→ sbproxy-2:10002 ← Sequre-2"
echo "  CP1 ↔ CP2: Sequre-1:9003 → sbproxy-1 ←files→ sbproxy-2:10003 ← Sequre-2"
echo ""
echo "Sequre port configuration:"
echo "  Sequre-0: SEQURE_PORT_BASE=8000"
echo "  Sequre-1: SEQURE_PORT_BASE=9000"
echo "  Sequre-2: SEQURE_PORT_BASE=10000"
echo ""
echo "Message files: $DATA_DIR"
echo ""
echo "Press Ctrl+C to stop all proxies"

# Wait for interrupt
trap "kill $PID0 $PID1 $PID2 2>/dev/null; echo ''; log 'Stopped all proxies'; exit 0" INT TERM
wait
