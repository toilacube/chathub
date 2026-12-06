# Chathub: rules for agents

## Rune only. The Qt app is reference material.

Chathub is the Rune app at the repository root (`src/`, `tests/`, `bin/`,
`docs/`, `inject/`, `i18n/`). All use and all new development happen there.

The Qt app in `legacy/` is no longer used or maintained. Read it only to see
how something was done before.

- New features, fixes, refactors, tests and docs go in the Rune app.
- Do not fix, build, test, package or install anything in `legacy/`, and do
  not keep it in step with Rune. Do not spend time on Qt-only bugs or Qt-only
  test failures.
- When you port behaviour from the Qt app, the Qt code is the reference. Carry
  its fixes over as Rune tests.
- `spikes/` (untracked, local) holds experiments. Ship nothing from there
  until it is ported into the Rune app.

See `CONTRIBUTING.md` for setup, tests (`bin/test`) and what a pull request
needs.
