# Kite skills

These are playbooks that Kite's background agents (Codex threads) read before they work with an app. They are written in Kite's own words.

## Layout
- Each skill is a folder with a `SKILL.md`.
- The frontmatter has `name` (same as the folder) and `description` (one line, no unquoted `: `).
- The body is 40–150 lines.
- `documents/csv_to_xlsx.py` is a stdlib-only helper that the `documents` skill uses.

## Every skill follows the same order
1. Find.
2. Gotchas.
3. Draft before you act.
4. Ask the user to approve the exact text (`ask_user`).
5. Do it.
6. Read the result back before saying done.

## The skills
- **Connected apps:** gmail, google-calendar, google-drive-docs, notion, slack, linear, github, jira.
- **Mac apps:** apple-notes, apple-reminders, apple-calendar, apple-mail, spotify-music, mac-apps.
- **Files and tools:** obsidian, documents, build-site, vercel-deploy, web-research, kite-browser.

## How they reach Codex
The app copies this folder to `Kite.app/Contents/Resources/skills`. Then it calls `skills/extraRoots/set` with:
- that folder;
- `~/.claude/skills`, if it exists.

Use `connectors::skill_roots` to build the list. `~/.codex/skills` and `~/.agents/skills` are already Codex user roots. Call it again after every app-server spawn, because the setting is not saved.

## Checks
- `cargo test -p connectors` parses every SKILL.md: frontmatter, the name matches the folder, and the body length.
- Every AppleScript snippet compiles with `osacompile`. The Spotify lines are the exception: they need Spotify installed.
