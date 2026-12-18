# Paths report

## Status
done

## Commits
Single commit on branch `paths` (see `git log -1`): "Open a pasted path or web address from the top row".

## What changed
- New `src/providers/paths.rs`: pure `parse(query, home) -> Option<Target>` (Path | Url) plus a `Paths` provider (one `metadata` call per query, no listing). Row title "Open <name>" ("Open /" for root), subtitle `display_dir` (~-relative), icon via `files::icon_name`; URL rows "Open <host>" with the URL as subtitle and the web-browser icon. Enter = `Outcome::Spawn(xdg-open key)` (same as the files provider). Key = absolute path / URL, so frecency works.
- `providers/mod.rs`: `ProviderId::Paths`, `Kind::Path`. `config.rs`: Paths is not switchable (like Apps). `engine.rs`: Path tier -1 (above answers and apps; Web fallback stays tier 6), `kind:path` / `/path` / `/url` filter words.
- `app.rs` (2 lines): registered the provider; Reveal/Preview filter now `paths::is_file_row(i)` (File rows and `/`-keyed Path rows; URL rows excluded) so Ctrl-Enter/Ctrl-Y reuse `files::reveal/preview`.

## Tests
- `cargo test --release`: 221 passed, 0 failed, 1 ignored (one run showed `settings::tests::check_reports_the_version_line_a_failure_and_a_missing_tool` failing under parallel load; passed on both reruns, untouched code).
- 11 new in `providers::paths` (parsing: absolute, ~, ~/x, quoted with spaces, file:// with %20/localhost/bad escape, http(s), plain words, relative, "/", trailing slashes; exists/missing against a per-test temp dir; Enter outcome; URL row not a reveal row) + 1 engine test (path > answer > app > web).
- Mutations, each turned a test red: absolute-path check flipped; host-empty check flipped; percent-decode removed; Path tier dropped from engine; URL rows allowed to reveal. All restored.
- `cargo clippy --release`: no warnings in paths.rs; `cargo fmt` clean.

## vdesk check
Screenshots in /tmp/claude-1000/paths/run1/: q1.png (`~/Documents/my notes.md` -> "Open my notes.md", "~/Documents", top, selected), q2.png (quoted absolute folder -> "Open Documents", "~", folder icon, top above the calculator answer row), q3.png (https URL -> "Open github.com" with URL subtitle, above Ask and Google), q4.png (`~/nope` -> no path row, only Ask/Google). Enter was not pressed in vdesk; the Outcome is covered by unit tests. vdesk stopped.

## Deviations
- Added `Kind::Path`/`ProviderId::Paths` rather than reusing File (File rows have late-merge and selection logic). Path tier is -1, not 0, because the first vdesk run showed the answers provider turning an absolute path into a bogus "answer" row that outranked it.

## Open questions
- The answers provider evaluating `/tmp/.../Documents` as a calculation (shows the path back as an answer row) looks like a quirk worth a look separately.
