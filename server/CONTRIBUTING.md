# Contributing to AgentsServer

This directory contains the maintained server in the AgentsDock repository.
Desktop client changes belong in `../electron/`; mobile changes in `../mobile-react/`.

## Development and tests

Follow the [Rust build and test instructions](README.md). Use temporary state and synthetic profiles for tests. Never point integration checks at live services or chat history.

## Documentation

Keep the README focused on installation and basic use. Detailed API contracts,
security invariants, compatibility notes, and verification records belong in
versioned `docs/` files. Existing notes describe their stated version or test
scope; they are not a guarantee that a feature is in every published release.

Useful references include [chat mailbox](docs/CHAT_MAILBOX.md),
[async routes](docs/ASYNC_CHAT_ROUTES.md), and
[OpenCode verification](docs/OPENCODE_READINESS_2026-09-11.md).

## Before opening a pull request

- Run relevant tests and explain any skipped or environment-dependent checks.
- Keep changes focused; do not deploy or restart an existing service as part of
  a test run.
- Never commit chat state, uploads, tokens, `.env` files, private hostnames,
  personal machine paths, or compiled caches.
- Review `git diff --check` and include user-facing behavior and compatibility
  notes in the PR description.
