#!/usr/bin/env python3
"""
Measures real cold-start + MCP JSON-RPC round-trip latency and Peak RSS memory
of the compiled release `inkant mcp --stdio` binary over real OS stdin/stdout pipes.
"""

import json
import resource
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
BIN = ROOT / "target" / "release" / "inkant"
VAULT = ROOT / "vault-samples"


def measure_mcp_session() -> dict:
    t0 = time.perf_counter()
    proc = subprocess.Popen(
        [str(BIN), "mcp", "--stdio", "--vault", str(VAULT)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    assert proc.stdin and proc.stdout

    def call(payload: dict) -> tuple[dict, float]:
        ts = time.perf_counter()
        proc.stdin.write(json.dumps(payload) + "\n")
        proc.stdin.flush()
        line = proc.stdout.readline()
        dt_ms = (time.perf_counter() - ts) * 1000.0
        return json.loads(line), dt_ms

    init_resp, init_ms = call(
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "inkant-bench", "version": "0.1.0"},
            },
        }
    )
    cold_to_ready_ms = (time.perf_counter() - t0) * 1000.0
    assert init_resp["result"]["serverInfo"]["name"] == "inkant"

    proc.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
    proc.stdin.flush()

    _, list_ms = call({"jsonrpc": "2.0", "id": 2, "method": "prompts/list", "params": {}})
    search_latencies = []
    for i in range(20):
        resp, ms = call(
            {
                "jsonrpc": "2.0",
                "id": 10 + i,
                "method": "tools/call",
                "params": {"name": "search_prompts", "arguments": {"query": "dmsc", "limit": 5}},
            }
        )
        assert "code-review" in resp["result"]["content"][0]["text"]
        search_latencies.append(ms)

    get_resp, get_ms = call(
        {
            "jsonrpc": "2.0",
            "id": 99,
            "method": "prompts/get",
            "params": {
                "name": "code-review",
                "arguments": {"language": "Rust", "focus": "并发与安全", "code": "fn main() {}"},
            },
        }
    )
    assert "fn main()" in get_resp["result"]["messages"][0]["content"]["text"]

    # Read /proc/<pid>/status VmHWM (Peak RSS in kB) before clean shutdown
    peak_rss_kb = 0
    try:
        for line in Path(f"/proc/{proc.pid}/status").read_text().splitlines():
            if line.startswith("VmHWM:"):
                peak_rss_kb = int(line.split()[1])
                break
    except Exception:
        pass

    proc.stdin.close()
    proc.wait(timeout=5)
    search_latencies.sort()

    return {
        "cold_start_to_initialize_ms": round(cold_to_ready_ms, 3),
        "initialize_rpc_ms": round(init_ms, 3),
        "prompts_list_ms": round(list_ms, 3),
        "prompts_get_ms": round(get_ms, 3),
        "search_tool_p50_ms": round(search_latencies[len(search_latencies) // 2], 3),
        "search_tool_p95_ms": round(search_latencies[int(len(search_latencies) * 0.95) - 1], 3),
        "mcp_peak_rss_mb": round(peak_rss_kb / 1024.0, 2),
    }


def measure_cli_cold_start(runs: int = 20) -> dict:
    times_ms = []
    peak_rss_kb = 0
    for _ in range(runs):
        t0 = time.perf_counter()
        proc = subprocess.run(
            [str(BIN), "doctor"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=True,
        )
        times_ms.append((time.perf_counter() - t0) * 1000.0)
        assert proc.returncode == 0
    ru = resource.getrusage(resource.RUSAGE_CHILDREN)
    peak_rss_kb = ru.ru_maxrss
    times_ms.sort()
    return {
        "cli_doctor_p50_ms": round(times_ms[runs // 2], 3),
        "cli_doctor_p95_ms": round(times_ms[int(runs * 0.95) - 1], 3),
        "cli_peak_rss_mb": round(peak_rss_kb / 1024.0, 2),
    }


if __name__ == "__main__":
    if not BIN.exists():
        print(f"Release binary missing: {BIN}", file=sys.stderr)
        sys.exit(1)
    cli_stats = measure_cli_cold_start()
    mcp_stats = measure_mcp_session()
    print(json.dumps({"cli": cli_stats, "mcp": mcp_stats}, indent=2))
