# Ropewalk

A Linux desktop SSH session manager in Rust, inspired by SecureCRT and Royal TS.
GTK 4 window, folder tree on the left, terminals in tabs and split panes on the right.

- `SPEC.md` says what v1 does and does not do. It wins over your assumptions.
- `design/main-window.png` and `design/main-window-dark.png` show the agreed look, `design/settings.png`, `design/connection.png` and `design/netbox-server.png` (also with `-dark`) the configuration windows, `design/tree-marks.png`, `design/all-settings.png` and `design/folder.png` (also with `-dark`) where settings come from. SPEC.md section 10 has its colors and rules.
- `PLAN.md` holds the milestones. Work on one milestone at a time, in order.

## How to work here

1. Read `SPEC.md` and the current milestone in `PLAN.md` before writing code.
2. Implement only that milestone. Do not start features from "Later" in the spec.
3. A milestone is done when every item under its "Done when" is shown to work. Then tick it in `PLAN.md` and stop so the user can try it.
4. If the spec is unclear or turns out to be wrong, ask. Do not silently change it.
5. Use original names, icons and texts. Do not copy assets or wording from SecureCRT or Royal TS.
6. Write all text in US English: texts in the app, documents, comments, names in the code, commits, issues and pull requests ("color", "gray", "license", "canceled"). Names from outside, such as `gio::Cancellable`, stay as they are.

## Commands

```
cargo run
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo audit
```

All but `cargo run` must pass before a milestone is called done.

System packages (Ubuntu 24.04 / Debian names):
`libgtk-4-dev libadwaita-1-dev libvte-2.91-gtk4-dev pkg-config build-essential`

Headless UI check: `xvfb-run -a dbus-run-session cargo run`

## Issues and pull requests on GitHub

These rules apply to every issue and pull request you open, without being asked. Look for an existing issue first and extend it instead of opening a second one.

Pull requests: always assigned to the user, with `gh pr create --assignee alexblaeuer`. Write `Closes #n` for the issue they solve.

Issues always have all of these:

| | Value |
|---|---|
| Assignee | `alexblaeuer` |
| Type | `Bug` (something works wrongly), `Feature` (new or changed behavior) or `Task` (other work) |
| Priority | `Urgent` (data loss, security, app unusable), `High` (blocks daily work), `Medium` (noticeable improvement) or `Low` (nice to have) |
| Effort | `Low` (a few places), `Medium` (several parts or open questions) or `High` (redesign, new storage or many dialogs) |
| Status | `Todo`. GitHub sets it when the issue is assigned |

Choose type, priority and effort yourself and say in your answer what you chose. The text starts with "Problem" and ends with a "Done when" checklist. In between, use "Current behavior", "Wanted behavior", "Details" and "To decide" where they help.

```
gh issue create --assignee alexblaeuer --type Feature --title "..." --body-file FILE
# Priority is field 51999474, Effort is field 51999477
echo '{"issue_field_values":[{"field_id":51999474,"value":"Medium"},{"field_id":51999477,"value":"Low"}]}' |
  gh api -X POST repos/alexblaeuer/ropewalk/issues/N/issue-field-values --input - --silent
# Always check the result
gh api repos/alexblaeuer/ropewalk/issues/N --jq '{assignees: [.assignees[].login], type: .type.name, status: .status.name, fields: [.issue_field_values[] | {(.issue_field_name): .single_select_option.name}] | add}'
```

If something is missing or the status is not `Todo`, fix it or tell the user.

## Layout

```
crates/core   no GTK: model, settings inheritance, storage, vault, SSH sessions, known hosts,
              logging, broadcast, highlighting, inventory, NetBox client, import and export
crates/app    GTK UI only: window, tree, tabs, panes, dialogs
```

In `core`, `inventory` is the neutral model of remote inventories and `netbox` the first `Source` behind it (SPEC.md section 15). Only `netbox` may know how NetBox works. The UI uses `inventory` only.

`core` must never depend on `gtk4`, `libadwaita` or `vte4`. Logic that can be tested without a window belongs in `core`.

## Rules that must not be broken

Threads
- GTK objects live on the main thread only. SSH and file work runs on a Tokio runtime in other threads.
- The two sides talk over bounded `async-channel` channels. Never block the main thread, and never call `block_on` there.

Terminal
- Do NOT subclass `vte4::Terminal`. In vte4 0.10.0 this crashes (double free) as soon as the terminal emits `commit`. Use the wrapper widget in SPEC.md section 6.
- Send the bytes from the `commit` signal to the SSH channel. This covers typing, paste and the terminal's own replies.

Secrets
- Never log, print or put into an error message: passwords, passphrases, private keys, the master password, or anything typed by the user.
- Secret-holding types use `secrecy` / `zeroize` and must not derive a revealing `Debug`.
- No home-made cryptography. Use the crates and parameters in SPEC.md section 5.
- Never accept a host key without a check against known hosts. There is no "accept all" option, not even for tests: tests use a temporary known-hosts file.

NetBox
- Only `GET` requests, ever. Remote devices and groups are never editable in Ropewalk.
- Send the token only to the configured scheme, host and port. No redirects, no option to skip certificate checks.
- Data from NetBox and from imported files is untrusted input: validate and limit it.

Exports
- A file containing a password, passphrase or token is always encrypted. Never add a way around this.

Files
- Write config and vault files atomically: temp file in the same folder, `fsync`, rename.
- Vault, logs and their folders are created with mode 0600 / 0700.

Code
- No `unwrap()` or `expect()` outside tests, except where a comment explains why it cannot fail.
- `thiserror` for errors in `core`. The UI shows a readable message, not a debug string.
- Ask before adding a dependency that SPEC.md does not list.
