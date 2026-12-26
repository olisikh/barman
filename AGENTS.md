# Agent guidance

Before changing Barman, read [docs/README.md](docs/README.md) and the relevant roadmap, learnings, architecture, configuration or plugin API page. Check existing decisions before asking the user to revisit them. Keep work within the requested milestone and distinguish planned, implemented and verified behavior.

Track milestone progress in [docs/roadmap.md](docs/roadmap.md): mark work in progress when it starts; record delivered scope, validation evidence and blockers as they change; mark it complete only when its acceptance criteria are verified. Preserve unfinished or unverified work explicitly.

Record evidence-backed discoveries and unresolved issues in [docs/learnings.md](docs/learnings.md) as work proceeds. Update the authoritative reference when behavior or a decision changes.

Before changing Rust code, read [docs/rust-style.md](docs/rust-style.md) for ownership, error-handling, unsafe, and verification rules.

## Deployment completion

Barman and plugin changes that affect the deployed bar are not complete until the dotfiles deployment is synchronized:

1. Update `~/.dotfiles` for any stale or newly required plugin configuration or defaults.
2. Advance the `barman` flake input and hash/lock entries to the pushed Barman commit.
3. Commit and push the Barman and/or plugin changes, then commit and push the dotfiles changes.
4. Apply or reload the deployment when appropriate and verify the live host is using the updated binary and plugins.
