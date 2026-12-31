# Contributing

## Ground rules

- The design corpus in `docs/design/` is the source of truth for *what* gets
  built; the constitution (`.specify/memory/constitution.md`) governs *how*.
  Changes to the tool surface, layers, schemas, trait seams, or dependency
  stack need to trace to the corpus — deviations are named in the PR, never
  slipped in.
- Features flow through the Spec Kit sequence (see `specs/001`–`015` for the
  shape): spec → clarify → plan → tasks → analyze → implement. Small fixes
  don't need the ceremony; new capabilities do.

## The quality gate

Every commit must pass the same gate CI enforces:

```bash
cargo fmt --all -- --check && cargo clippy --all-features --all-targets -- -D warnings && cargo test --all-features --tests
```

`pre-commit install` adds hooks that format the code and run clippy and the
markdown and file checks; they do not run the tests. Tests are required, written through
the trait seams (`ModelClient`, `Storage`, `Embedder`, …) so the suite runs
without network, keys, or disk. MSRV is pinned in `Cargo.toml` and verified
by CI.

## Mutation testing

[cargo-mutants](https://mutants.rs) injects small bugs into the code and reports
the ones no test catches ("missed").

On a pull request, the `Mutants` workflow mutates only the changed lines, in
four shards. A missed mutant fails it: write a test that catches it or, when no
test can, exclude it in `.cargo/mutants.toml` with the reason. A weekly run
(`mutants-report.yml`, also startable by hand) reports on the security-relevant files without failing
on what it finds.

Locally:

```bash
cargo install cargo-mutants --version 27.1.0 --locked
cargo mutants -f <file>            # one file
git diff origin/main... > pr.diff  # or only what your branch changes
cargo mutants --in-diff pr.diff
```

cargo-mutants builds in a copy of the tree, which recompiles Z3. `--in-place`
with a warm target folder avoids that: it edits the files and puts them back, so
do not edit them while it runs.

## Build notes

The bundled `z3` needs cmake; the first clean build takes ~5 minutes. On
Windows, point `CMAKE` at the VS Build Tools cmake.

## PRs

Feature branches only; keep commits incremental with meaningful messages.
PRs that ship user-visible behavior also append to `## [Unreleased]` in
`CHANGELOG.md` (Keep a Changelog 1.1.0).
