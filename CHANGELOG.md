# Changelog

## 0.5.0 - 2026-12-18

- Renamed from limitswap to workshift: the binary, crate, npm package and Homebrew formula. See "Upgrading from limitswap" in the README.
- Config and state move from `~/.config/limitswap` and `~/.cache/limitswap` to `~/.config/workshift` and `~/.cache/workshift` on the first run. The old cache path stays as a link, so paused sessions still find their checkpoints.
- New `WORKSHIFT_CONFIG`, `WORKSHIFT_STATE_DIR` and `WORKSHIFT_T3_SETTINGS` variables. The `LIMITSWAP_*` names still work in 0.5.x.
- `workshift install-hooks` replaces hooks that limitswap installed, and `--uninstall` removes them.
- Hook notices now start with `[workshift]`.

## 0.4.5 - 2026-12-18

- New `handoff_steps` config table: set a handoff step for one harness (`claude-code`, `t3`, `pi`, or your own `--harness` name). An entry there wins over `handoff_step`.
- `limitswap hook ... --harness` accepts any name. An unknown harness is treated like plain Claude Code and can get its own step from `handoff_steps`.
- The Pi handoff note no longer names the retired `claude-sdk` provider. It now says that a model naming no account, such as `claude-acct/auto/<model>`, moves by itself.
- README: the Pi section describes the current setup (the two entry points a Pi user wires in, with claude-acct + pi-claude-bridge as an example).
- Internal: harness-specific behaviour moved into one `Harness` type (#1). Nap records keep the same harness names on disk, so paused sessions from 0.4.4 still resume.
- CI now runs `cargo test` and `cargo clippy -D warnings` on Ubuntu and macOS for pushes to main and pull requests.
