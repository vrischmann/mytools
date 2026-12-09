# mytools

A multi-binary Rust workspace containing personal utility tools.

## Tools

| Tool | Description |
|------|-------------|
| **gitjuggling** | Run a git command in all repositories under the current working directory |
| **git-stacked** | Visualize stacked git branches and their relationships |
| **cargo-target-clean** | Interactively find and clean Cargo target directories to free disk space |
| **git-journal** | Summarize git commits for journal entries across work and personal repos |
| **humanize** | Display a byte size in human-readable form (e.g. 1024 → 1KiB) |

## Building

```bash
# Build all binaries (release mode)
cargo build --release

# Build in debug mode
cargo build --workspace
```

Binaries are output to `target/release/`.

## Development

```bash
# Run tests
cargo test --workspace

# Run clippy
cargo clippy --workspace -- -D warnings

# Run a specific binary
cargo run --release -p <package> -- <args>
```

## Installation

```bash
# Install all binaries to ~/.cargo/bin/
just install-all

# Or install individually
cargo install --path gitjuggling
cargo install --path git-stacked
cargo install --path cargo-target-clean
cargo install --path git-journal
cargo install --path humanize
```


## Tool Details

### gitjuggling

Run git commands across multiple repositories in parallel.

```bash
# Fetch all repos under current directory
gitjuggling fetch --all -p

# With verbose output
gitjuggling -v pull

# Control depth and concurrency
gitjuggling -d 5 -c 4 status
```

See [gitjuggling/README.md](gitjuggling/README.md) for more details.

### git-stacked

Visualize stacked branch hierarchies to manage feature branch dependencies.

```bash
cd /path/to/repo
git-stacked
```

See [git-stacked/README.md](git-stacked/README.md) for more details.

### cargo-target-clean

Find and remove Cargo build artifacts interactively using fzf.

```bash
# Scan default directory ($HOME/dev)
cargo-target-clean

# Scan a custom directory
cargo-target-clean --base-dir /path/to/projects
```

See [cargo-target-clean/README.md](cargo-target-clean/README.md) for more details.

### git-journal

Generate journal entries from git commits.

```bash
# Today's commits
git-journal

# Specific date
git-journal --date 2026-03-24

# Date range
git-journal --date "2026-03-20..2026-03-24"

# Plain format
git-journal --format plain
```

See [git-journal/README.md](git-journal/README.md) for more details.

### humanize

Display a byte size in human-readable form using binary units.

```bash
humanize 1024      # 1KiB
humanize 1234567   # 1.18MiB
```

See [humanize/README.md](humanize/README.md) for more details.



### ansible-password-agent

Install it on each machine that runs Ansible.

```sh
cargo install --locked --path ansible-password-agent
```

On macOS, register the per-user service from your graphical login session:

```sh
ansible-password-agent install-launch-agent
```

This writes and validates the plist in `~/Library/LaunchAgents` and registers
it for this login. You can run the command again while the cache is active.
If the plist changes, the running service picks up the new configuration
at your next login. Passwords stay in memory until expiry, clearing or
logout.

On Linux the cache uses the kernel session keyring. Run the preparatory
command and your Ansible client in the same login session.

`ansible-password-agent arm` fetches both passwords from 1Password and opens
an eight-hour window. Use `arm --seconds 3600` for one hour.
`ansible-password-agent status` reports expiry without displaying credentials.
`ansible-password-agent clear` ends the prepared window early. Reads and
status checks leave the deadline fixed.

The Ansible password helpers use `--cache-only --type vault` or
`--cache-only --type become` for remote sessions. Missing or expired
credentials cause these calls to fail immediately. Invoking the helper
without `--cache-only` allows interactive 1Password access.
