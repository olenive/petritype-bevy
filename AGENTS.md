# Working here
- The viewer shows what a net does and decides nothing: code and drawing cannot disagree.
- The page's contract (`web/EMBEDDING.md`) and `manifest.json` are read by other programs: a change to either is agreed before it is built.
- Commit messages: a short plain subject and a concise bulleted body in plain English. No attribution trailers.
- Mind the disk. Rust build output and Linux containers run to hundreds of GB: check free space before heavy or parallel runs (`just housekeeping`), hold subagents to the same, and remove the containers, images, worktrees and scratch copies you made as soon as you are done.

# Code
- The petritype-rs crates are read by path, so `../petritype-rs` must be checked out; the tests also run the Python runner from `../petritype`.
- Gates before hand-over: `just check` (the suite under both runners, clippy with no warnings, `cargo fmt --check`); `just` lists the recipes. CI runs the same, then `just check-browser`, on every push to `main` and every pull request.
- A change is handed over with a browser bundle built at its commit: commit, then `just handover`, which adds the browser checks, the bundle and the page's tests to the gates. The page recipes refuse a bundle built at another commit or older than the code.

# Writing
- Plain English: technical terms yes, jargon no. Say what is true rather than what is not. Name the thing, never an issue number.
- Name a concept by the Petri net literature's term where one exists, and never use a term in a sense the literature does not give it. Check before coining a name; where no term exists, use plain words.
- Keep the markdown files short. When you touch one, tidy it and shrink it where you can: say the same in fewer words without losing meaning, remove what the code now says, and keep decisions with their reasons and what is still open.
