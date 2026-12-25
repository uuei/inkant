#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

echo "=== 1. Building release binaries (inkant-cli & inkant-desktop) ==="
cargo build --release -p inkant-cli -p inkant-desktop

CLI_BIN="$ROOT/target/release/inkant"
DESKTOP_BIN="$ROOT/target/release/inkant-desktop"
CLI_SIZE_BYTES=$(stat -c%s "$CLI_BIN")
DESKTOP_SIZE_BYTES=$(stat -c%s "$DESKTOP_BIN")
DIST_SIZE_BYTES=$(du -sb "$ROOT/apps/desktop/dist" | awk '{print $1}')

echo "=== 2. Running 500 / 2,000 / 5,000 bilingual doc search & template benchmarks ==="
B500=$("$CLI_BIN" bench --docs 500 --json)
B2000=$("$CLI_BIN" bench --docs 2000 --json)
B5000=$("$CLI_BIN" bench --docs 5000 --json)

echo "=== 3. Running CLI & MCP stdio real process cold-start + RSS benchmarks ==="
PROC_BENCH=$(python3 "$ROOT/scripts/bench/bench_mcp_stdio.py")

echo "=== 4. Running Spike B 400-tx concurrent WAL stress test ==="
cargo test -p inkant-mcp --release --test spike_b_mcp_wal --quiet

OUT_JSON="$ROOT/scripts/bench/latest_results.json"
python3 - <<PY > "$OUT_JSON"
import json, platform, os
data = {
    "environment": {
        "os": platform.platform(),
        "cpu_count": os.cpu_count(),
        "arch": platform.machine(),
    },
    "artifact_sizes": {
        "cli_release_bytes": int("$CLI_SIZE_BYTES"),
        "cli_release_mb": round(int("$CLI_SIZE_BYTES") / (1024*1024), 2),
        "desktop_release_bytes": int("$DESKTOP_SIZE_BYTES"),
        "desktop_release_mb": round(int("$DESKTOP_SIZE_BYTES") / (1024*1024), 2),
        "frontend_dist_bytes": int("$DIST_SIZE_BYTES"),
        "frontend_dist_kb": round(int("$DIST_SIZE_BYTES") / 1024, 2),
    },
    "corpus_500": json.loads('''$B500'''),
    "corpus_2000": json.loads('''$B2000'''),
    "corpus_5000": json.loads('''$B5000'''),
    "process_and_mcp": json.loads('''$PROC_BENCH'''),
}
print(json.dumps(data, indent=2, ensure_ascii=False))
PY

echo "=== Benchmark suite complete! Saved to $OUT_JSON ==="
cat "$OUT_JSON"
