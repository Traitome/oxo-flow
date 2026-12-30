## Description

A clear and concise description of the changes in this pull request.

## Related Issues

Fixes #<!-- issue this PR closes on merge; remove the line if none -->
Refs #<!-- related issue that should stay open; remove the line if none -->

## Type of Change

- [ ] Bug fix (non-breaking change that fixes an issue)
- [ ] New feature (non-breaking change that adds functionality)
- [ ] Breaking change (fix or feature that would cause existing functionality to change)
- [ ] Documentation update
- [ ] Refactoring (no functional changes)
- [ ] Performance improvement
- [ ] CI/CD or build configuration change

## Checklist

- [ ] I have read [CONTRIBUTING.md](../CONTRIBUTING.md) and the [full contributing guide](../docs/guide/src/development/contributing.md), and I follow the [Code of Conduct](../CODE_OF_CONDUCT.md)
- [ ] My PR title is a Conventional Commit (`<type>(<scope>): <summary>`) — it becomes the squashed commit subject and the CHANGELOG entry; I did **not** edit `CHANGELOG.md` by hand
- [ ] My code follows the project's coding style, and `cargo fmt -- --check` plus `cargo clippy --workspace --all-targets -- -D warnings` pass with zero warnings
- [ ] `make ci` passes locally (or every gate relevant to this change; the `ci:` target in the `Makefile` is the authoritative list)
- [ ] I have added tests that prove my fix or feature works, and the suite passes (`make test` runs `cargo test --workspace` with `target/debug` on `PATH` and `--test-threads=1`)
- [ ] I have updated documentation as needed, including the regenerated Chinese pages + `docs/guide/i18n/state.json` when English guide pages changed (`python3 -I scripts/translate_docs.py translate --workers 2`, or `record-direct <paths>` for hand-written translations)
- [ ] Generated artifacts are regenerated in this PR where relevant: SPA static files (`cd frontend && npm run build`, commit `crates/oxo-flow-web/static/`), VS Code completion data (`cd editors/vscode && npm run generate`), embedded `SKILL.md` (`make sync-skill`), `docs/claims.json` when a claimed number changes
- [ ] Breaking changes are described below (what breaks and the migration path)
- [ ] My changes do not introduce new compiler warnings

## Testing

Describe the tests you ran and how to reproduce them:

```bash
make test
cargo test -p oxo-flow-core <module_or_test_name>
cargo test --test <integration_test> <test_name>
```

## Breaking Changes

If this PR includes a breaking change, describe what breaks and how users should migrate. Otherwise write "None".

## Screenshots / Output

If applicable, add screenshots or command output to demonstrate the change.

## Review

Routine PRs need one approving review from a maintainer or designated reviewer;
significant changes need at least two maintainer approvals and a 5-business-day
comment period; major changes follow the RFC process (`rfc` label). See
[GOVERNANCE.md](../GOVERNANCE.md).
