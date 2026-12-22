---
version: "0.1.2"
level: auto
processes:
  design: auto
  implementation: auto
  testing: auto
  documentation: auto
  review: auto
  deployment: auto
---

This format is based on [AI-DECLARATION.md](https://ai-declaration.md/en/0.1.2).

## Notes

- FerroScreen is AI-agent generated. Its requirements, architecture, code, tests, documentation, CI and releases are
  written by AI agents: [Hermes Agent](https://hermes-agent.nousresearch.com) running [Claude](https://claude.ai)
  by Anthropic for the maintainer (@gx1400), plus the agents contributors bring (Claude Code, Antigravity and others).
- Most changes are reviewed by an AI agent, not by a person. The maintainer merges, or delegates merging to his agent.
- The human developers are hams playing with these tools. They are **not** competent in Rust or shell scripting and
  do not review the code line by line. Treat every part of the code base as unreviewed by a human expert.
- Guardrails are automated, not human: CI gates (fmt, clippy, tests, coverage, cargo-deny, shellcheck, bats,
  gitleaks), rules for agents in [`AGENTS.md`](AGENTS.md), and recorded decisions in `docs/decisions.md`.
- Third-party components FerroScreen installs or drives (Chromium, labwc, cage, systemd and others) are written by
  their own authors; this declaration covers FerroScreen's own code and docs.
