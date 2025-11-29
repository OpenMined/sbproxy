# sbproxy - File-Based Transport for Sequre MPC

## Overview

sbproxy is a TCP-to-file proxy that enables Sequre MPC computations to communicate through files instead of direct TCP connections. This allows integration with SyftBox's file-based synchronization system.

## Architecture

```
┌─────────────┐     TCP      ┌───────────┐     Files     ┌───────────┐     TCP      ┌─────────────┐
│  Sequre-0   │◄────────────►│ sbproxy-0 │◄─────────────►│ sbproxy-1 │◄────────────►│  Sequre-1   │
│  (CP0)      │              │           │               │           │              │  (CP1)      │
└─────────────┘              └───────────┘               └───────────┘              └─────────────┘
                                   ▲                           ▲
                                   │         Files             │
                                   └───────────┬───────────────┘
                                               │
                                         ┌───────────┐     TCP      ┌─────────────┐
                                         │ sbproxy-2 │◄────────────►│  Sequre-2   │
                                         │           │              │  (CP2)      │
                                         └───────────┘              └─────────────┘
```

## How It Works

### 1. Party Roles in MPC

In Sequre's 3-party MPC:
- **CP0 (Party 0)**: Trusted Dealer - generates and distributes cryptographic material
- **CP1 (Party 1)**: Compute Party 1 - holds secret shares, performs computation
- **CP2 (Party 2)**: Compute Party 2 - holds secret shares, performs computation

### 2. Connection Direction Rule

Sequre uses a deterministic rule: **lower PID listens, higher PID connects**.

| From | To | Who Listens | Who Connects |
|------|-----|-------------|--------------|
| CP0 | CP1 | CP0 listens on port `base+1` | CP1 connects |
| CP0 | CP2 | CP0 listens on port `base+2` | CP2 connects |
| CP1 | CP2 | CP1 listens on port `base+3` | CP2 connects |

### 3. Port Calculation

```
port = SEQURE_PORT_BASE + offset_major + offset_minor

Where:
  offset_major = min(from_pid, to_pid) * num_parties
  offset_minor = max(from_pid, to_pid)
```

Example with `SEQURE_PORT_BASE=8000` and 3 parties:
- CP0↔CP1: `8000 + 0*3 + 1 = 8001`
- CP0↔CP2: `8000 + 0*3 + 2 = 8002`
- CP1↔CP2: `8000 + 1*3 + 2 = 9003` (but with different port bases, see below)

### 4. Local Testing Port Configuration

When running all parties on the same machine, each needs a different `SEQURE_PORT_BASE`:

| Party | SEQURE_PORT_BASE | Ports Used |
|-------|------------------|------------|
| CP0   | 8000             | 8001, 8002 (listens) |
| CP1   | 9000             | 9001 (via sbproxy), 9003 (listens) |
| CP2   | 10000            | 10002, 10003 (via sbproxy) |

### 5. sbproxy Interception

sbproxy intercepts Sequre's TCP connections:

**For the lower PID (listener side):**
- sbproxy connects TO the local Sequre process
- Forwards data to/from files

**For the higher PID (connector side):**
- sbproxy listens FOR the local Sequre process
- Forwards data to/from files

```
Example: CP1 connecting to CP0

Without sbproxy:
  Sequre-1 ───TCP───► Sequre-0 (port 8001)

With sbproxy:
  Sequre-1 ───TCP───► sbproxy-1 (port 9001) ───files───► sbproxy-0 ───TCP───► Sequre-0 (port 8001)
```

## File Format

### Message Files

Location: `<data_dir>/<from_pid>_to_<to_pid>/`

Files:
- `msg_<seq>.msg` - Message data with length prefix
- `msg_<seq>.ready` - Marker file indicating message is complete

Format:
```
[8 bytes: little-endian u64 length][data bytes]
```

### Directory Structure

```
sandbox/mpc_messages/
├── 0_to_1/          # Messages from CP0 to CP1
├── 0_to_2/          # Messages from CP0 to CP2
├── 1_to_0/          # Messages from CP1 to CP0
├── 1_to_2/          # Messages from CP1 to CP2
├── 2_to_0/          # Messages from CP2 to CP0
└── 2_to_1/          # Messages from CP2 to CP1
```

## Usage

### All-in-One Script

```bash
./syqure.sh run example/distributed_sum.codon
```

This starts:
1. 3 sbproxy instances (one per party)
2. 3 Sequre processes (one per party)

### Manual Execution

**Terminal 1 - Start proxies:**
```bash
mkdir -p sandbox/mpc_messages/{0_to_1,0_to_2,1_to_0,1_to_2,2_to_0,2_to_1}

sbproxy/target/release/sbproxy --pid 0 --parties 3 \
  --data-dir sandbox/mpc_messages --base-port 8000 --sequre-base-port 8000 &

sbproxy/target/release/sbproxy --pid 1 --parties 3 \
  --data-dir sandbox/mpc_messages --base-port 9000 --sequre-base-port 9000 &

sbproxy/target/release/sbproxy --pid 2 --parties 3 \
  --data-dir sandbox/mpc_messages --base-port 10000 --sequre-base-port 10000 &
```

**Terminal 2 - Party 0:**
```bash
SEQURE_PORT_BASE=8000 SEQURE_CP_IPS="127.0.0.1,127.0.0.1,127.0.0.1" \
  ./sequre.sh example/distributed_sum.codon 0
```

**Terminal 3 - Party 1:**
```bash
SEQURE_PORT_BASE=9000 SEQURE_CP_IPS="127.0.0.1,127.0.0.1,127.0.0.1" \
  ./sequre.sh example/distributed_sum.codon 1
```

**Terminal 4 - Party 2:**
```bash
SEQURE_PORT_BASE=10000 SEQURE_CP_IPS="127.0.0.1,127.0.0.1,127.0.0.1" \
  ./sequre.sh example/distributed_sum.codon 2
```

## sbproxy CLI Options

```
sbproxy --pid <PARTY_ID> --parties <NUM_PARTIES> --data-dir <PATH> \
        --base-port <PORT> --sequre-base-port <PORT>

Options:
  --pid              Party ID (0, 1, or 2)
  --parties          Total number of parties (default: 3)
  --data-dir         Directory for message files
  --base-port        Port base for sbproxy listeners
  --sequre-base-port Port base that Sequre uses (usually same as base-port)
```

## Environment Variables

| Variable | Description | Example |
|----------|-------------|---------|
| `SEQURE_PORT_BASE` | Base port for Sequre connections | `8000` |
| `SEQURE_CP_IPS` | Comma-separated IPs for each party | `127.0.0.1,127.0.0.1,127.0.0.1` |

## The @distributed Decorator

To use sbproxy, Sequre programs must use the `@distributed` decorator instead of `@local`:

```python
from sequre import sequre, distributed, Sharetensor as ST

@sequre
def secure_add(mpc, a, b):
    return a + b

@distributed
def demo(mpc):
    # Each party provides their input
    a = ST.enc(mpc, 5 if mpc.pid == 1 else 0, source_pid=1, modulus=mpc.default_mpc_modulus)
    b = ST.enc(mpc, 9 if mpc.pid == 2 else 0, source_pid=2, modulus=mpc.default_mpc_modulus)

    result = secure_add(mpc, a, b)

    if mpc.pid in (1, 2):
        print(f"CP{mpc.pid}: sum = {result.reveal(mpc)}")

demo()
```

**Key differences from @local:**
- `@local`: Uses `fork()` to spawn all parties in one process tree
- `@distributed`: Each party runs as a separate process, takes party ID from command line

## SyftBox Integration

sbproxy enables Sequre MPC over SyftBox's file sync:

```
Computer A (CP1)              SyftBox Cloud              Computer B (CP2)
┌─────────────────┐          ┌─────────────┐          ┌─────────────────┐
│ Sequre-1        │          │             │          │ Sequre-2        │
│     ↓           │          │             │          │     ↓           │
│ sbproxy-1       │──files──►│  Sync       │──files──►│ sbproxy-2       │
│ (writes 1_to_2/)│          │  Service    │          │ (reads 1_to_2/) │
└─────────────────┘          └─────────────┘          └─────────────────┘
```

Each computer:
1. Runs their own Sequre party process
2. Runs their own sbproxy instance
3. sbproxy writes/reads files that SyftBox syncs between computers

## Troubleshooting

### "Connection refused" messages
Normal during startup - sbproxy retries until Sequre starts listening.

### Hanging after connections established
Check all 3 sbproxy and 3 Sequre processes are running:
```bash
ps aux | grep -E "(sbproxy|codon)" | grep -v grep
```

### Empty message directories
Messages are cleaned up after successful transfer. Check during execution, not after.

### Port conflicts
Ensure each party uses a different `SEQURE_PORT_BASE` when running on the same machine.
