# Repository Guidelines

## Project Structure

Read `JapanStockRank_Spec_v1.2.md` for product requirements and acceptance tests, and `PROGRESS.md` for status. The Cargo workspace contains:

- `crates/`: `domain`, `forecast`, `market_data`, `ai_contract`, `exchange`, `store`, and `engine` (use cases and acceptance tests)
- `cli/` (`stockrank`), `stockrank-if/` (`stockrank-mcp`), and `gui/` (`stockrank-gui`, CXX-Qt, not a default member)
- `tools/yahoo/`: optional Python script that builds import CSVs from JPX and Yahoo Finance; not packaged
- `packaging/` for systemd user units, the deb script, licenses, and performance checks; `docs/` for the Japanese guide and test results

The GUI runs the `stockrank` command and never writes the database. In `stockrank-if/`, `spec/` holds tool definitions and JSON schemas, `examples/` fictional fixtures, and `clients/` Codex and Claude configuration and prompts. Keep AI payloads at `schema_version` `"1.1"` for compatibility. Never edit an applied file in `crates/store/migrations/`; add a new one.

## Build and Local Development

Run these commands from the repository root. The GUI also needs Qt 6 development packages.

- `cargo build --release --locked` builds `stockrank` and `stockrank-mcp`; add `-p stockrank-gui` for the GUI. Track `Cargo.lock`.
- `packaging/build-deb.sh` builds the Debian package in `dist/`.
- `cargo run -p stockrank-mcp -- --client codex --demo-dir "$(mktemp -d)"` starts the stdio server with isolated demo storage. Reserve stdout for protocol messages.
- `cargo test --workspace --locked` runs all Rust tests.

## Coding Style

Use four spaces in Rust and Python. Use `snake_case` for functions and variables, `UpperCamelCase` for Rust types, and `UPPER_SNAKE_CASE` for constants. Check formatting with `cargo fmt --all -- --check` and lint with `cargo clippy --workspace --all-targets --locked -- -D warnings`.

## Testing Guidelines

Name Rust tests after observable behavior, such as `live_mode_rejects_demo_and_late_submission`. Cover successful calls, rejected inputs, and duplicate submissions. Use temporary directories and fictional data.

For contract checks, build the release binary, then from `stockrank-if/` create a Python 3.11+ environment and run the same MCP SDK checks against the mock and release binary.

```sh
python3 -m venv .venv
.venv/bin/python -m pip install -r tests/requirements.txt
.venv/bin/python tests/check_contract.py
.venv/bin/python tests/check_contract.py "$PWD/../target/release/stockrank-mcp"
```

Test the CSV script from `tools/yahoo/` with `.venv/bin/python -m unittest` (no network).

Keep embedded tool schemas synchronized with standalone schemas. Map new features to the acceptance cases in section 15 of the product specification.

## Commits and Pull Requests

Use short imperative subjects such as `Reject expired review submissions`. Describe the behavior change, link related issues, list checks run and skipped, and include screenshots for visible UI changes. Keep credentials and live exchange files out of commits.
