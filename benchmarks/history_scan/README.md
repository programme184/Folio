# Event journal language experiment

This experiment compares a small, real AgentsServer workload shape: scanning
JSONL event records and retaining `id`, `seq`, and `type`. The fixture is
synthetic. Each implementation returns the same counts and totals; `bench.py`
checks them before timing. It builds Go and Rust in release mode, then records
median wall time and child peak RSS over three runs. The fixture lives in an
ignored temporary directory under `dist/` and is removed afterward.

Run from the repository root:

```sh
AGENTSDOCK_BENCH_GO=/path/to/go/bin/go python3 benchmarks/history_scan/bench.py
```

`AGENTSDOCK_BENCH_RECORDS`, `AGENTSDOCK_BENCH_PAYLOAD_BYTES`, and
`AGENTSDOCK_BENCH_REPEATS` control the workload. Python `full` uses the standard
JSON decoder and constructs all event values. Python `projected` uses the
current `transcript_reader.jsonl_records` bounded projection parser. Go and
Rust deserialize only the retained fields while validating the input JSON.
These are different implementations of the same *valid-fixture projection*,
not proof of complete production parity. In particular, the prototypes do not
implement the server's raw record receipts, cancellation, truncation detection,
resource budgets, concurrent append fencing, or provider-specific event rules.
They are not wired into the server and must not be used for a production import.

The test isolates parsing throughput. It does not measure HTTP, SQLite,
provider latency, startup, deployment size, or the complete chat experience.
Use it to select a candidate for a contract-complete vertical slice, then
measure that slice across the actual client/server boundary before migration.
