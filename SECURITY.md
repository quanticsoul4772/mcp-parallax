# Security Policy

## Reporting a vulnerability

Use GitHub's private vulnerability reporting on this repository
(Security → Report a vulnerability). Reports go directly to the maintainer;
please do not open a public issue for anything exploitable.

## Scope notes for reviewers

Parallax is an MCP stdio server that runs inside other people's agent
sessions, so its security posture is part of its design:

- **Capabilities are off by default.** Network egress (memory embeddings,
  research search and page text from Exa, Jev requests to TypeSafe,
  telemetry) and filesystem reads (`grounded_verify`) exist only when their
  env vars are set; absent, the memory, research and `grounded_verify` tools
  are not in the catalog.
- **Redaction**: text sent to Voyage and to TypeSafe is redacted first
  (secret-shaped environment values, common password, token and key forms, and
  long random-looking strings). It is pattern matching, not a guarantee.
- **Call text is stored by default**: the arguments and the result (or error)
  of each `verify`, `unstick`, `diverge`, `decide`, `elicit`,
  `grounded_verify`, `check` and `research` call are kept in the
  `invocation_texts` table of the local database (`DATABASE_PATH`). They are
  redacted first, by the same pattern matching, so a secret in an unusual form
  can be stored; if redaction fails, nothing is stored. A result can quote
  file or web text, such as what `grounded_verify` read. Each field is cut at
  64,000 characters. Rows older than 30 days are deleted when a server opens
  the database; deleted bytes can stay in the file until SQLite reuses the
  space. The database is not encrypted. The text is never exported to
  telemetry, sent to another service or logged. Set
  `PARALLAX_RECORD_CONTENT=off` to store none.
- **No page fetches**: research gets search results and page text from Exa;
  Parallax requests no source page itself, and the removed
  `FETCH_ALLOW_PRIVATE` and `FETCH_TIMEOUT_MS` stop startup if set.
- **Root confinement**: `grounded_verify` resolves locators only inside
  `GROUNDED_VERIFY_ROOT`, confined at startup.
- **Secret-named files**: `grounded_verify` refuses files whose names mark them
  as likely secrets (`.env`, private keys, credential files, anything under
  `.ssh`). An exact path to one fails the call; a glob leaves them out and says
  so. With its root inside such a folder, or at a drive root or the home
  folder, the server leaves `grounded_verify` out. This
  guards against accident and misdirection; it is not a boundary, and a secret
  in an ordinarily named file is still read.
- **No `unsafe`**, no `unwrap`/`expect` on production paths
  (compiler/clippy-enforced), stdout reserved for the JSON-RPC channel.
- **Dependency gate**: a weekly `cargo audit` workflow fails on known
  advisories; Dependabot keeps the lockfile current.

## Supported versions

Pre-1.0: only the tip of `main` is supported; fixes land there.
