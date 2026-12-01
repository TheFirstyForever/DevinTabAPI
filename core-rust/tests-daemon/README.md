# Daemon integration tests

End-to-end test harness for `devin-tab-cli daemon` (protocol: `docs/daemon-protocol.md`).

## Files

- `mock_backend.py` — a mock tab backend: answers `echo`, emits a `tick`
  notification every second, crashes on demand (`die`), never answers `slow`.
- `run_test.py` — harness: writes a fixture manifest, spawns the real daemon,
  drives it over `ws://127.0.0.1:8793` and verifies the whole protocol contract.
- `daemon-test.log` — stderr of the last daemon run (test artifact, regenerated).

## Running

```
cargo build                      # in core-rust, produces target/debug/devin-tab-cli.exe
py tests-daemon\run_test.py      # full run (~35s, includes the 30s timeout test)
py tests-daemon\run_test.py --fast       # skip the 30s timeout test (~15s)
py tests-daemon\run_test.py --real-home  # use real ~/.devin/tabs/mock-tab instead of a hermetic fixture
```

Requires `websocket-client` (`py -m pip install websocket-client`).

## How it works

The harness writes `fixture-tabs/mock-tab/devin-tab.json` pointing at the
current python interpreter + `mock_backend.py`, then launches the daemon with
`DEVIN_TABS_DIR` pointing at that fixture (the daemon honors this override;
without it the daemon scans the real `~/.devin/tabs`). In `--real-home` mode
the manifest is written into the real `~/.devin/tabs/mock-tab` instead and
removed afterwards — no override is used, so the default path resolution is
exercised exactly as in production.

Verified: hello, echo round-trip, `-32001`/`-32002`/`-32000` daemon errors,
backend error passthrough, subscribe/unsubscribe, push fan-out to multiple
connections, per-connection id namespace isolation, crash supervision with
backoff restart, 30s backend timeout.
