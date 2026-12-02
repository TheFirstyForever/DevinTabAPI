# Contributing

Thanks for your interest! This project binary-patches the Devin Desktop client,
so most contributions are signature updates, runtime improvements, or new ideas
for the tab platform.

## Project layout

- `core-rust/` - the patcher CLI, tray app and daemon (Rust). Start here.
- `core-rust/signatures.toml` - the regex signature rules that locate patch points
  in the minified client bundle.
- `core/` - legacy Python patcher (fallback) and the injected runtime JS.
- `docs/` - daemon protocol documentation.
- `devin-tab-api.d.ts` - TypeScript definitions of the tab API for plugin authors.

## Building and testing

```sh
cd core-rust
cargo test
cargo build --release
```

Requires a Rust toolchain matching `core-rust/rust-toolchain.toml` on Windows.

## Verifying signatures against a live client

After a Devin Desktop update, signatures may drift. Check them with:

```sh
devin-tab-cli verify --path <client assets dir> --signatures core-rust/signatures.toml
```

`VERIFY OK` means every active rule matches exactly one location. A `CountZero`
or `FileUnresolved` result means the upstream client changed and the signature
needs adaptation - that investigation is the heart of most contributions.

## Pull requests

- Keep diffs focused: one change per PR, no drive-by reformatting.
- Run `cargo test` before submitting.
- If you touch signatures, include the `verify` output in the PR description.
