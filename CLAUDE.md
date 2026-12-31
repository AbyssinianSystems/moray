# CLAUDE.md

Moray is the video editor of Hadal. Read `CLAUDE.md` in `AbyssinianSystems/hadal` first: its hard rules (Rust, ports, typed commands, recipes, tokens, licence, REUSE) apply here too.

## What goes where

- Moray becomes a program of its own that Hadal starts (hadal ADR-062). No app code before its engine is picked.
- Engine ports and adapters live in hadal, also the ones only Moray uses (hadal ADR-001).
- hadal crates are pinned by git `rev`, with the URL spelled exactly `https://github.com/AbyssinianSystems/hadal`.
- `spikes/` is throwaway code with its own workspace. Its results are in `docs/`.
- Decisions go in `adr/ADR-XXX-short-title.md`, same rules as hadal's `adr/README.md`. A decision about a port or an adapter goes in hadal.

## Working here

Moray follows the shared project playbook. Pull requests go to `main` and squash.

- Branch from `main` and open the pull request against it. Use a new branch for every work pull request, and don't reuse a name after its pull request merges. If your session was assigned one branch, create another `claude/` branch for the next pull request.
- The pull request title is a conventional commit and the branch a conventional branch (`feature/`, `bugfix/`, `hotfix/`, `chore/`, or an agent prefix such as `claude/`). `scripts/check-conventions` checks both. Pull requests are squash merged: the title becomes the commit, so write it for users and mark a breaking change with `!`.
- Before pushing: `reuse lint`, and `cargo fmt --check`, `cargo clippy` and the tests for what you changed.
- While this repo is private it has no rulesets, and GitHub may not start its CI (`BDR-011` in AbyssinianSystems). Nothing then stops a bad merge: read every check yourself, run the same ones locally, and say in the pull request which ran where.
- A pull request that adds or supersedes an ADR opens as a draft and waits for Rihoj, unless Rihoj already made that choice in chat or on a card.
- Never force-push. A work branch does not have to be up to date. To resolve a conflict, merge `main` into it.
- After the merge, check CI on `main` for your commit. If it is red, fix or revert it and tell the coordinator. Do not stack pull requests.
- Put "Closes #N" in the pull request text, or "Part of #N" if it doesn't finish the issue. Questions and read-only checks need no issue.
- Repo settings, rulesets, tags and anything that publishes need Rihoj's word.
- GPL-3.0-or-later for code, CC-BY-SA-4.0 for docs. No GPL-3.0-only part ships, C and C++ engines included (hadal ADR-042).
