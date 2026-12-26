# Ropewalk plan: v1

One milestone per Claude Code session, in this order. Each ends with something you can try.
Risky parts (SSH and terminal) come first, so problems show up early.

Prompt for each session:

> Read CLAUDE.md, SPEC.md and PLAN.md. Implement the next open milestone only. First show me your plan and any questions. When all "Done when" items work, tick them and stop.

## M1: One working terminal
Workspace with `core` and `app`, main window, one SSH session to a host given on the command line, host key check, password and key login.

Done when:
- [x] `cargo run -- user@host` opens a usable shell
- [x] `vim`, `htop` and `tmux` display correctly, also after resizing the window
- [x] Unknown, changed and revoked host keys behave as in SPEC section 6
- [x] Printing a 200 MB file keeps the window responsive and memory stable
- [x] Wrong password, unreachable host and dropped connection show clear messages
- [x] The integration test server runs in `cargo test`

## M2: Tabs and split panes
Done when:
- [x] Tabs and nested splits open, move focus and close correctly
- [x] Dividers resize panes at any depth, respect the smallest size, and `vim` redraws correctly afterwards
- [x] The menu bar and status bar exist and show the functions built so far
- [x] Every pane reports its own correct size to the server
- [x] A pane can be dragged to another edge, another tab or its own tab, and `htop` keeps running through it
- [x] Closing live sessions asks first, and no connection or task is left behind
- [x] Enter reconnects a disconnected pane

## M3: Connection tree
Credentials are still asked for at each connect. Build the general settings inheritance (SPEC section 11) here, with logging and login as its first users. The other settings follow in later milestones.

Done when:
- [x] Folders and connections can be created, edited, searched and deleted, with folders at least four levels deep
- [x] Dragging moves and reorders items in the tree, and refuses to put a folder inside itself
- [x] Dragging a connection onto a pane edge or the tab bar opens it there
- [x] Several items can be selected, moved and deleted together, and Ctrl+Z undoes it
- [x] Inheritance passes all tests listed in section 11
- [x] The tree can be resized, and its width and open folders are remembered
- [x] Everything survives a restart
- [x] A damaged or newer `connections.toml` is reported and not overwritten

## M4: Vault and shared credentials
Done when:
- [x] One credential works for several connections, directly and through a folder
- [x] Changing the credential takes effect at the next connect everywhere
- [x] Wrong master password, automatic lock and password change work
- [x] No secret appears in config files, app logs or error messages (shown by a test)

## M5: Session logging
Done when:
- [x] Logging can be set on folders and connections and is inherited over several levels; "off" on a connection overrides a folder
- [x] Plain and raw logs are written from the first output on, with a new file for each connect
- [x] A changed setting applies at the next connect and leaves open sessions alone
- [x] Plain logs of normal shell work read cleanly
- [x] A full disk stops the log, not the session

## M6: Command bar
Done when:
- [x] One line and several lines reach exactly the marked panes and no others, in order
- [x] The text box can be resized and remembers its height
- [x] Disconnected targets are skipped and reported
- [x] Confirmations appear as specified
- [x] Ctrl+Shift+F finds text in the scrollback

**Checkpoint: from here Ropewalk is usable for daily work.** Use it for a few days and collect what bothers you before going on.

## M7: Quick connect, SSH agent, jump hosts, commands after login
Done when:
- [x] Quick connect and `ropewalk user@host` work without saving anything
- [x] Login through the SSH agent works, with and without a chosen key
- [x] A connection through two jump hosts works, and every hop checks its host key
- [x] Two sessions behind the same jump host ask for its login only once
- [x] Loops are refused, and errors name the hop that failed
- [x] Commands after login run at the right moment, also after a reconnect

## M8: Labels, colours and highlighting
Start with a short test that colours a word in live output without disturbing `vim`, `htop` and coloured prompts. If that does not work well, stop and report before building the editor.

Done when:
- [x] Labels and colour schemes are inherited and change at once in open sessions
- [x] Highlight sets can be created, tested on sample text and assigned
- [x] `vim`, `htop` and logs are unaffected by highlighting
- [x] A 200 MB file still prints fluently with highlighting on

## M9: Templates and editing many
Done when:
- [x] New connections can start from a template, and a connection can be saved as one
- [x] Changing one field on 50 connections leaves all other fields alone, and one undo reverses it

## M10: NetBox, reading
In `core` only, plus the dialog to add a server and "Test connection".

Done when:
- [x] All tests listed in SPEC section 15 pass
- [x] Devices and virtual machines from a real NetBox are read completely, with the chosen filters
- [x] The preview count matches the number shown in NetBox for the same filters
- [x] A test proves that only `GET` is sent, and the token only to the configured server

## M11: NetBox in the tree
Done when:
- [x] Two NetBox servers appear as separate sections next to the local tree
- [x] Names, addresses and places cannot be changed there; opening, searching and settings on groups work
- [x] Tree levels can be combined freely and differ between the two servers
- [x] Empty groups disappear when that option is on
- [x] One device, several devices and a whole group can be copied to the local tree, by menu and by dragging
- [x] Local copies stay as they are after the next sync
- [x] With NetBox unreachable, the last state is shown with its age and still works

## M12: Import and export
Done when:
- [ ] An export with credentials can be imported on a second computer and works there
- [ ] It is impossible to export a credential or token unencrypted (shown by a test)
- [ ] The import preview, all conflict choices and "Undo import" work
- [ ] Imported commands after login stay off until confirmed

## M13: Release
Settings page, shortcut overview, README, `.deb` package, app icon (original design).

Done when:
- [ ] The package installs and runs on a clean Ubuntu 24.04
- [ ] `cargo audit` reports nothing open
- [ ] The manual check from SPEC section 9 is done

## After v1
See "Considered for future releases" in SPEC section 1.
