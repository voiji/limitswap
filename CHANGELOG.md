# Changelog

## 0.4.5 - 2026-12-18

- New `handoff_steps` config table: set a handoff step for one harness (`claude-code`, `t3`, `pi`, or your own `--harness` name). An entry there wins over `handoff_step`.
- `limitswap hook ... --harness` accepts any name. An unknown harness is treated like plain Claude Code and can get its own step from `handoff_steps`.
- The Pi handoff note no longer names the retired `claude-sdk` provider. It now says that a model naming no account, such as `claude-acct/auto/<model>`, moves by itself.
- README: the Pi section describes the current setup (the two entry points a Pi user wires in, with claude-acct + pi-claude-bridge as an example).
- Internal: harness-specific behaviour moved into one `Harness` type (#1). Nap records keep the same harness names on disk, so paused sessions from 0.4.4 still resume.
- CI now runs `cargo test` and `cargo clippy -D warnings` on Ubuntu and macOS for pushes to main and pull requests.
