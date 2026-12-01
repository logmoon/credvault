# Memory — Headless Export CLI + v0.2.0

Last updated: 2026-12-01

## What was built

- **`credvault export`** — a headless CLI that reads one vault entry and writes
  exactly one field to stdout. The vault is decrypted in Rust memory and the
  plaintext/password material is zeroized after output.
  - `--entry TITLE` (case-insensitive) or `--entry-id UUID`
  - `--field password|username|title|url` (default password)
  - `--json` for the whole entry
  - `--vault PATH` overrides the configured vault
  - refuses a terminal unless `--yes`; intended for pipes
  - no temporary files, no secrets in argv, no consumer-specific flags
- **`src-tauri/src/bridge.rs`** owns parsing, vault resolution, selection, and
  output. `main.rs` dispatches `export`, `--help`, and `--version` before Tauri.
- **Docs**: README CLI section and architecture data-flow/boundary entries.
- **Release v0.2.0**: version bumped in `package.json`, `package-lock.json`,
  `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml`, and `Cargo.lock`.
  Tag `v0.2.0` triggers CI + the Arch PKGBUILD sync.

## Decisions made

- **Generic export, not a Loki bridge** — CredVault must not know its consumers.
  The intended composition is a normal pipe:
  `credvault export ... | <consumer>`.
- **Prompt on the TTY, output on stdout** — `rpassword` reads/writes `/dev/tty`,
  so the master-password prompt cannot contaminate a piped secret.
- **Refuse terminal output by default** — prevents accidental shoulder-surfing
  and scrollback exposure; `--yes` is explicit.
- **No new keyring dependency** — the CLI uses the existing vault/crypto path.
- **Do not bump `packaging/arch/PKGBUILD` locally** — the tag workflow derives
  `pkgver`/`pkgrel` and the source hash; pre-bumping would make `pkgrel=2`.

## Current state

- Repo `github.com/logmoon/credvault` is **public**, default branch `master`.
- Tag `v0.2.0` published; release has `.deb`, `.AppImage`, `.rpm`, `.msi`, and
  NSIS `.exe` assets. CI synced `packaging/arch/PKGBUILD` to 0.2.0-1.
- Local Arch package built at
  `packaging/arch/credvault-0.2.0-1-x86_64.pkg.tar.zst`; installed package is
  still `0.1.1-1` until the sudo install step runs.
- `tasks/20260911-002114/task.md` is a pre-existing user modification; leave it
  out of release commits.

## Next session starts with

1. Install the built Arch package with `sudo pacman -U`; verify
   `credvault --version` and `credvault export --help`.
2. AUR submission is unblocked now that the repo is public.
