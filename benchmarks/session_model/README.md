# Session projection comparison

Run `server/.venv/bin/python benchmarks/session_model/bench.py --native-pythonpath /path/to/native/module`.
The script creates disposable state, checks identical projections and retained
large-payload references, and compares 2,000 records over five warmed runs.
`results.json` records one Linux development run using Python 3.12 and a release
native extension. Full provider observation construction is included; HTTP,
encoding, persistence, startup and provider execution are excluded. No RSS or
whole-server claim follows from this benchmark.

| Median seconds | Python | Mixed Rust bridge |
| --- | ---: | ---: |
| Summary | 0.012631 | 0.018818 |
| Detail | 0.014685 | 0.024945 |

The bridge is slower in both cases. Keep the migration opt-in while moving
registry/HTTP ownership into Rust, then measure the actual independent service.
Do not extrapolate this result to an unimplemented standalone path.
