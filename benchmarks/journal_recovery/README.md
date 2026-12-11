# Journal recovery benchmark

Use an isolated server Python environment with both the maintained runtime
requirements and the native wheel installed, then run from the repo root:

```sh
/isolated/server-env/bin/python benchmarks/journal_recovery/bench.py
```

The controller creates synthetic journals and private server state under a
temporary directory. Each implementation gets a separate subprocess and the
same source bytes. It warms one read, times five reads by default, and verifies
both the returned sequence and unchanged source SHA-256. `--repeats N` changes
the sample count. The two workloads are an ordinary journal tail and a large
record followed by malformed rows.

The Rust variant uses native reverse traversal with the legacy JSON decoder
policy adapter, so it tests the path actually wired into the Python host.
Peak RSS includes the complete Python server import and runtime libraries;
it is not an isolated measure of scanner memory. The benchmark does not
measure HTTP, provider latency, startup, fsync, SQLite or app responsiveness.
