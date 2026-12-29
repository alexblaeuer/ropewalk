# Ropewalk specification: v1

Items marked **[assumed]** were not confirmed by the user. They are sensible defaults and easy to change before the milestone that builds them.

## 1. Scope

### In v1

| Feature | Section |
|---|---|
| SSH login with password, key file, SSH agent or keyboard-interactive | 6, 12 |
| Tree of folders and connections, any depth, with inherited settings | 4, 11 |
| Encrypted vault with shared credentials and logins for single entries | 5 |
| Tabs and split panes, drag and drop, resizable | 6 |
| Command bar for many sessions | 8 |
| Automatic session logging | 7 |
| Warning before pasting several lines | 6 |
| Quick connect, jump hosts, commands after login | 12 |
| Colors per folder or connection, keyword highlighting | 13 |
| Templates, editing many connections at once | 14 |
| Remote inventory from one or more NetBox servers, read-only | 15 |
| Encrypted import and export of the configuration | 16 |
| Notification about new releases | 17 |

### Considered for future releases

Do not build these in v1 and add no code for them. Only keep the data model open to them (stable IDs, a file version number).

- **Connecting:** port forwarding, proxy support, smart cards, X11 forwarding, serial console, Telnet, local shell in a tab, RDP and VNC, SSH agent forwarding, SSH certificates, console server as a second way to a device, automatic reconnect
- **Terminal:** copy on select, clickable links, own keyboard shortcuts, session lock, own color schemes, cursor style and line height, number of matches in the search, saving the scrollback to a file, details on hover (manufacturer of a MAC address, NetBox entry of an IP address)
- **Pasting:** clean-up rules (for example remove comments or prompts), pause between lines for slow devices, clipboard history
- **Organizing:** favorites and recent, import from CSV or SecureCRT, reopen last sessions, move a tab to its own window, online check, import from `~/.ssh/config`, PuTTY, MobaXterm, Termius and Excel, tags on connections, command palette, pinned tabs, "close other tabs", desktop notification when a session drops, restoring deleted items after a restart
- **Automation:** saved commands as buttons, scripting, daily log files and log headers, saved command sets that run on many devices and keep the output of each, live typing to several sessions
- **Logs:** search in all logs, compare two logs or outputs side by side, start and stop by hand, hide known secrets, encrypted logs, session recording with playback
- **Files:** SFTP file browser, Zmodem transfer, SCP for devices without SFTP
- **Network devices:** detect the manufacturer and choose a highlight set for it, command output as a table (TextFSM), search collected tables for a MAC or IP address, checks with expected values or against an earlier state, export of results as CSV or PDF
- **Changes:** change plans with checks before and after, approval for each device and a way back, use of the device's own rollback (for example `commit confirmed`), history of changes, warning before dangerous commands, configurations from a template (Jinja) and a table of values
- **Monitoring:** reachability, latency and packet loss of many hosts, also during a change, interface state and load over SNMP, network map from neighbor data, packet capture and a viewer for it
- **Notes:** history of problems and solutions for each device, runbooks in Markdown
- **AI assistant (optional):** explain output and suggest commands, with an own key or a local model, access for external assistants over MCP
- **Integration:** KeePass logins, device lists from a script, other remote inventories than NetBox (section 15 has the interface for them), updating copied devices from NetBox, team sharing, Proxmox, VMware and Hyper-V, unlocking the vault through the keyring of the desktop, encrypted sync between own computers, shared terminals, requests to the REST API of a device, central server with roles and audit log
- **Platforms:** Windows, macOS

Some of these touch rules of this project. Before one is planned, the user decides on:

- **AI assistant:** terminal output would leave the computer unless the model is local. At least: off by default, secrets removed before sending, nothing sent to a device without approval, no access to the vault.
- **Clipboard history, saved outputs, recordings and collected tables:** they can contain secrets, so storage and encryption have to be settled first.
- **Sync, shared terminals and central server:** they need a service outside this computer and a new security design.
- **Checks, changes and monitoring:** together they turn a session manager into a network automation tool. Decide on that direction before building the first part.

## 2. Platform and libraries

Linux, Wayland and X11. Baseline is Ubuntu 24.04: GTK 4.12+, libadwaita 1.5+, VTE 0.76+. Rust 1.92 or newer (required by gtk4).

| Purpose | Crate | Version checked Dec 2026 |
|---|---|---|
| UI | `gtk4` (feature `v4_12`), `libadwaita` (feature `v1_5`) | 0.11.5, 0.9.2 |
| Terminal | `vte4` (feature `v0_76`) | 0.10.0 |
| SSH | `russh` | 0.67.1 |
| Async | `tokio`, `async-channel` | 1.55, 2.5 |
| Files | `serde`, `toml` | 1, 1.2 |
| Vault | `argon2`, `chacha20poly1305`, `zeroize`, `secrecy` | 0.6, 0.11, 1.9, 0.10 |
| NetBox | `reqwest` (features `json`, `rustls`; no default features), `serde_json`, `url` | 0.13.5, 1, 2.5 |
| Highlighting | `regex`, and the parser crate `vte` renamed to `vte_parser` (not related to `vte4`) | 1.13, 0.15 |
| Hashed names in known hosts | `hmac`, `sha1`, `data-encoding` (also used by `russh`) | 0.13, 0.11, 2.11 |
| Other | `thiserror`, `tracing`, `tracing-subscriber`, `uuid`; `wiremock` and `tempfile` for tests | current |

These crates compile together with a single `gtk4` version.

`russh` had many security fixes in 2026. Keep it current, commit `Cargo.lock`, and run `cargo audit` before each release.

Why VTE: it is the terminal engine behind GNOME Terminal, so colors, Unicode, selection, scrollback and full-screen programs already work.

## 3. Data and storage

| File | Content |
|---|---|
| `$XDG_CONFIG_HOME/ropewalk/connections.toml` | Folders and connections. Readable, contains no secrets |
| `$XDG_CONFIG_HOME/ropewalk/templates.toml` | Connection templates |
| `$XDG_CONFIG_HOME/ropewalk/highlights.toml` | Highlight sets |
| `$XDG_CONFIG_HOME/ropewalk/inventories.toml` | Inventory servers with their source (for now only NetBox), filters and local connection settings. No tokens |
| `$XDG_CONFIG_HOME/ropewalk/settings.toml` | App settings, and when the last check for a new release was |
| `$XDG_DATA_HOME/ropewalk/vault.bin` | Encrypted credentials, own logins of entries, and tokens of inventory servers |
| `$XDG_DATA_HOME/ropewalk/before-import/` | The files that the last import changed, as they were before, for "Undo import" (section 16) |
| `$XDG_CACHE_HOME/ropewalk/inventory/<id>.json` | Last synced state of each inventory server, mode 0600 |
| `$XDG_DATA_HOME/ropewalk/logs/` | Session logs |
| `~/.ssh/known_hosts` | Shared with OpenSSH |

Every file has a `version` number. If the version is newer than the app knows, refuse to open the file and leave it untouched. If a file is damaged, show an error and never overwrite it. Keep one `.bak` of the previous version on each save.

**Folder**: id (UUID), name, parent id, sort position, connection settings.

**Connection**: id, name, parent folder id, sort position, host, port (default 22), connection settings, notes, optional origin (server id, object type, object id as text).

**Connection settings**, the same set on folders, connections, NetBox servers, NetBox groups and NetBox devices. Each is `inherit` unless set (section 11):

| Setting | Values | If set nowhere |
|---|---|---|
| Login | a vault credential; an own login of the entry, also in the vault; SSH agent with user name and optional key fingerprint; ask at each connect, with an optional user name | ask, without a user name |
| Logging | off, plain, raw | off |
| Jump host | none, or a local connection | none |
| Algorithms | strong only; strong and acceptable; also weak; all, also insecure; or an own selection of SSH methods (section 12) | strong and acceptable |
| Commands after login | none, or a list of lines. Lines from an import can be switched off (section 16) | none |
| Label | none, or text and color | none |
| Terminal colors | name of a color scheme | the scheme from the settings |
| Highlight set | none, or a set | none |

With "ask" and a user name, only the password is asked for. Without one, the dialog asks for both.

The window opens with the size and maximized state it had when it was closed, 1200 x 760 at first. If it was maximized, the size from before is kept as well. Both are in `settings.toml`.

If `connections.toml` was changed by something else since it was read (for example a second Ropewalk), it is not overwritten: the change is taken back, and the message offers to load the file again.

**Credential** (in the vault): id, name, user name, and either a password or a key file path with an optional passphrase. The private key itself stays in its file.

**Own login** (in the vault): like a credential, but without a name. It is entered in the settings of one connection, folder, inventory server, group or device, applies to everything that inherits from it, and is offered nowhere else.

- The readable files contain only its ID, never the user name, password or path of the key file.
- A changed login gets a new ID and the old one stays, so that undo brings back a login that works. A duplicate, and a device copied to the local inventory, start with the same login; changing it in one place does not change the other.
- Logins that nothing uses any more are removed the first time the vault is unlocked after a start. Those that "Undo import" could bring back stay. If a file cannot be read, nothing is removed.
- Templates and "Edit selected" do not offer it. "Save as template" leaves it out and says so.
- If it is not in the vault, for example after an import without credentials, the connection says so and asks for the login.

Deleting a credential that is in use shows where it is used and asks first. Affected entries change to `ask`, and neither undo nor redo brings the credential back. A connection whose credential does not exist says so and asks for the login. The same applies to deleting a connection used as a jump host (changes to none) and a highlight set in use (changes to none), except that undo brings a jump host back together with its uses. Inventory servers, their groups and devices keep a deleted jump host (section 15).

## 4. Connection tree

- Folders can be nested to any depth. Connections and folders can also sit at the top level.
- Create, rename, edit, duplicate and delete folders and connections.
- Drag and drop: onto a folder moves the item into it; between items changes the order; onto free space moves it to the top level. A line or outline shows where the item will land. A folder cannot be moved into itself or anything inside it.
- The edit dialog can also change the folder, so nothing depends on dragging.
- Moving an item can change its inherited settings. The panel below the tree always shows login and logging, plus jump host and label if there are any, "none" as jump host if it is set on the item itself, and algorithms if weak ones are allowed. It shows them as they apply and says for each where it comes from (section 11). Open sessions are not affected.
- The selected item's panel shows name, folder path, address, login and logging, with Open, Open in split and Edit. Below the settings, it says how many are set on the item itself, with a button "Settings hierarchy" (section 11).
- A small gray icon with two sliders marks folders, connections, inventory servers, groups and devices with settings of their own. Its tooltip names them, for example "Set here: Login, Jump host". Screen readers get the same text.
- Deleting a folder that is not empty states how many connections go with it and asks first.
- The tree has one section "Local" and one per NetBox server (section 15). Local folders and connections behave as described here.
- Several items can be selected with Ctrl and Shift, to move, delete, open or edit them together (section 14).
- Creating, editing, moving, duplicating and deleting can be undone with Ctrl+Z until the app closes, up to 100 steps. Ctrl+Shift+Z or Ctrl+Y redoes what was undone, step by step. A new change clears the steps that could be redone. These keys work only while the tree has the focus.
- A search field filters by name and host in all sections and keeps parent folders visible.
- Double-click or Enter opens a new tab. The context menu also offers "Open in split" and "Open all in folder" (asks first above 10 connections).
- Each entry shows whether it has an open session: a monitor icon that is filled when open, plus the text "open" (or "2 open").
- Rows are 24 px high, with a thin guide line for each folder level.
- The tree is resizable by dragging its right edge (`gtk::Paned`): 230 to 560 px, 262 px at first. Double-click on the edge resets it. The terminal area always keeps at least 420 px.
- Expanded folders and the tree width are remembered.
- Screen readers get whether a section or folder is expanded as a state, not as part of its name, and the level of each entry as its description. Sections are level 1.

## 5. Vault

- Created on first use of a saved credential, own login or NetBox token. The master password is entered twice and needs at least 10 characters. State clearly that it cannot be recovered.
- Key derivation: Argon2id, 64 MiB memory, 3 passes, 4 lanes, 16-byte random salt. Parameters are stored in the file header so they can be raised later. Reject header values outside sane limits before allocating memory.
- Encryption: XChaCha20-Poly1305 over the whole credential list, with a new 24-byte random nonce on every save. The header is authenticated as associated data.
- Changing the master password asks for the current one and re-encrypts with a new salt. Once the new file is written and verified, the `.bak` and a copy of the vault from before an import are deleted, because they would still open with the old password.
- Asked for at the first connection that needs it. A wrong password and a damaged file both fail to decrypt, so the message mentions both.
- Locks after 15 minutes without app activity (5, 15, 30, 60 minutes or never, chosen in the Credentials dialog) and through a menu item. Keys, clicks and scrolling in Ropewalk count as activity, server output does not. Time in suspend counts as idle. Locking wipes the key and credentials from memory and leaves open sessions running.
- The names of credentials are only shown while the vault is open.
- If the vault was changed by something else since it was read, it is not overwritten: it is locked, and the change has to be made again.
- Passwords are hidden in dialogs. Copying one to the clipboard is not offered in v1.

Known limit: `russh` takes passwords as ordinary strings, so a short-lived copy cannot be wiped by us. Keep our own copies wiped and the hand-over as late as possible.

## 6. Sessions and terminal

### Host keys
Checked against `~/.ssh/known_hosts` before any login data is sent.

- **Known, same key**: continue.
- **Unknown host**: show host, key type and SHA-256 fingerprint. Choices: "Accept and save", "Accept once", "Cancel". Cancel is the default.
- **Changed key**: stop and show a clear warning with the file, the line and the new fingerprint. Choices: "Trust new key", which replaces the stored key of that type for this host only, "Accept once", "Cancel". Cancel is the default.
- **Host known with another key type only**: say so in the dialog. Do not present it as an ordinary new host.

Put this in its own module. The helper `check_known_hosts` in russh 0.67.1 is not enough on its own: it skips `@revoked` lines, does not match wildcard entries, and reports "unknown" when only another key type is stored. Our module must handle all three, plus hashed host names. A revoked key is always refused.

Offer the key types already stored for a host first. Do not offer host certificates in v1, since russh leaves their validation to the application.

### Connecting
- States: connecting, waiting for user, connected, disconnected (with reason). Show the state in the tab.
- Every opened connection connects at once, also in a tab in the background, without selecting that tab or taking the keyboard. It starts with the size that its pane has when the tab is shown, because some devices ignore later changes.
- At most 5 sessions in the background connect at the same time, and the next one follows when one is connected, has failed or waits for the user. A session whose tab is selected does not wait. Questions of sessions in the background appear at once, one after the other, and name their session. The vault asks once for all that need it. After a failure nothing is tried again by itself.
- 15-second connect timeout. Keepalive every 30 seconds, disconnect after 3 missed.
- Request `xterm-256color` and a shell. Pass the terminal size at start and after each change.
- When the user leaves the session, for example with `exit`, its pane closes, and the tab with its last pane. The exit status does not matter, because a shell returns that of its last command. The window stays open, and the keyboard stays where it is, unless it was in that pane. Without any pane left, it goes to the tree.
- The pane stays open after everything else: a connection error, a shell stopped by a signal, a log that is not complete, and an end without any input in the last 30 seconds (typed, pasted or sent from the command bar). The last one is for devices that log out idle users, and for servers that refuse a user with a message right after the login. The text stays readable, the reason is shown, and Enter reconnects in the same pane.
- "Reconnect" in the Session menu or in the header of a pane closes the session in that pane and connects again in the same pane, with its current size. "Reconnect all in tab" does this for every pane of the tab. Layout and scrollback stay, and a dimmed line with date and time shows where the new session starts. This line also appears when reconnecting with Enter, and never in a log. If a connected session is affected, one question comes first, and Enter confirms it. Disconnected panes connect again too, and those that are connecting or waiting for the user are left alone. This is never done without the user, for example after a split.
- Key login needs the exact path of the key file (on the command line: `-i <file>`). Ropewalk never looks for keys in the usual places and does not read `~/.ssh/config`.
- Failed login: up to 3 attempts with a prompt, then stop. A stored password is tried only once and counts as an attempt, so accounts do not get locked. A password typed after that is not saved.
- Fast output (`cat` on a large file) must not freeze the window or grow memory without limit. Use bounded channels so the SSH window slows the server down.

### Terminal widget
Do not subclass `vte4::Terminal`: in 0.10.0 that aborts with a double free at the first `commit`. VTE also has no signal for a changed column or row count. This wrapper solves both and was tested with the versions above:

```rust
// Parent class is gtk::Widget. Not adw::Bin: a layout manager would
// bypass size_allocate.
#[derive(Default)]
pub struct TermView {
    last: Cell<(i64, i64)>,
    pub vte: vte4::Terminal,
}

impl ObjectImpl for TermView {
    fn constructed(&self) {
        self.parent_constructed();
        self.vte.set_parent(&*self.obj());
    }
    fn dispose(&self) {
        self.vte.unparent();
    }
}

impl WidgetImpl for TermView {
    fn measure(&self, o: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
        let m = self.vte.measure(o, for_size);
        (m.0, m.1, -1, -1)
    }
    fn size_allocate(&self, w: i32, h: i32, baseline: i32) {
        self.vte.allocate(w, h, baseline, None);
        let now = (self.vte.column_count() as i64, self.vte.row_count() as i64);
        if now != self.last.get() {
            self.last.set(now);
            // report the new size to the SSH channel
        }
    }
}
```

SSH output goes in through `feed()`. Input comes out through `connect_commit`, which also delivers pasted text and replies to terminal queries.

### Tabs and panes
- `adw::TabView` for tabs: reorder, close, rename. Nested `gtk::Paned` for splits: right or down, any depth.
- The title of a tab is the name of its active session. With several panes, the number of the others stands at the right side of the tab, before the close button, like "+2" for "web-01". A tab renamed by the user shows that name and the number of all its panes, like "(3)" for "Web servers". Disconnected panes count too. With one pane there is no number, and the number is never part of the name when renaming. The state, if there is one to show, comes before the title. If the space is too small, the text is cut off, but never the number.
- Every split is resizable by dragging the divider. A pane cannot be made smaller than 170 x 85 px; in a window too small for that, the panes share the space. Double-click on a divider makes both halves equal. With the divider focused, the arrow keys move it.
- When the window changes size, panes keep their share of the space.
- While dragging a divider, limit size messages to the server to about 10 per second and always send the final size.
- Drag a connection from the tree onto a pane to open it there. The nearest edge (left, right, top, bottom) decides the split, and the target half is highlighted before dropping. Dropped on the tab bar, it opens in a new tab.
- Drag a pane by its header to another edge, onto another tab, or onto the free part of the tab bar for its own tab. The session must stay connected and keep its scrollback: move the existing terminal widget, do not create a new one.
- Host key check and vault unlock apply to dropped connections in the same way.
- Each pane is its own SSH connection. Splitting opens the same connection again.
- The active pane is clearly marked.
- A tab in the background is marked when one of its panes has new output, until the tab is selected. The selected tab is never marked. What comes with every login does not count: everything until the shell has been silent for 500 ms, at the latest after 5 seconds, and the same again after the commands after login. The answer to something typed or sent from the command bar always counts. There is no setting for this.
- Closing a tab or the window with live sessions asks first.
- Pasting text with a line break asks first and shows the text, which can be edited there. Exactly the text that is shown gets pasted, and the heading follows the number of lines. Without any text, nothing can be pasted. The dialog can be switched off in the settings.

Default shortcuts:

| Action | Keys |
|---|---|
| Close tab / pane | Ctrl+Shift+W / Ctrl+Shift+K |
| Split right / down | Ctrl+Shift+O / Ctrl+Shift+E |
| Reconnect all in tab | Ctrl+Shift+R |
| Move between panes (terminal focused) | Alt+arrow keys |
| Next / previous tab, going round at both ends | Ctrl+Tab / Ctrl+Shift+Tab |
| Copy / paste | Ctrl+Shift+C / Ctrl+Shift+V |
| Find in scrollback | Ctrl+Shift+F |
| Command bar | Ctrl+Shift+B |
| Quick connect | Ctrl+Shift+Q |
| Open all selected entries in new tabs, also everything in selected folders (tree focused) | Ctrl+Enter |
| New connection / New folder (tree focused) | Ctrl+N / Ctrl+Shift+N |
| Duplicate (tree focused) | Ctrl+D |
| Undo / redo (tree focused) | Ctrl+Z / Ctrl+Shift+Z or Ctrl+Y |

Settings: font, light/dark/system colors, scrollback lines (default 10,000), audio bell (default off).

- The audio bell is one setting for the whole app: text fields, dialogs and terminals. When it is off, Ropewalk makes no sound. A change applies at once, also to open sessions.

## 7. Session logging

- Logging is configured on folders and connections and inherited down the tree (section 11). There is no start or stop button in the session itself.
- The edit dialogs offer "From folder", with the inherited value in brackets, then Off, Plain text and Raw.
- The setting is read when a session connects or reconnects. Changing it does not affect sessions that are already open, and the dialog says so.
- Logging starts before the first output is shown, so nothing is missed. Each connect or reconnect writes a new file.
- The pane header shows "logging" while a log is being written.
- Only server output is logged, never keystrokes. Text the server echoes back does appear, so the settings page must say that logs can contain sensitive data.
- **Plain**: readable text with control sequences removed. Backspace and carriage return are applied within the current line, so corrected typing and progress bars read properly. Full-screen programs will not look good in this mode. Optional timestamp per line.
- **Raw**: the exact bytes received.
- File name template, default `{folder}/{name}_{date}_{time}.log`. `{folder}` is the full folder path in the tree, one folder on disk for each level; it is empty for top-level connections. Values are cleaned so a connection name cannot point outside the log folder. Existing files are never overwritten; a number is added.
- Flushed at least once per second. If writing fails (disk full), logging stops with a visible warning and the session continues.

## 8. Command bar (send to many)

- A bar at the bottom, hidden by default, with a multi-line text box. It shows 4 lines at first, can be resized by dragging its top edge, and remembers its height.
- Enter starts a new line. Ctrl+Enter or the Send button sends. Holding the keys sends again and again. Alt+Up in the box brings back the previous command.
- While the box is empty, a short help text in it names the most important keys. It is never sent, and screen readers get it as well.
- Lines are sent in order, each followed by Enter, without waiting for the previous command to finish. The text is sent exactly as it is in the box, with blank lines at the start, in the middle and at the end: "show clock" and one line break send the command and one more Enter.
- An empty box is one blank line and sends one Enter, one line break sends two, and so on. Blank lines alone are not kept in the history.
- While the bar is open, Ctrl+Space sends a single space without Enter, for example for the next page at `--More--`. This works wherever the keyboard is, except in the tree, where the key selects entries. With the bar hidden, or a dialog open, the key works as usual. It goes to the same targets with the same confirmation, and the text in the box stays.
- The Send button states what will happen, for example "Send 3 lines to 4 sessions", or "Send Enter to 4 sessions" with an empty box.
- Targets, in the "Send to" menu: "Active session", "Sessions in active tab" and "All sessions". The active session is the active pane of the selected tab. It changes at once with the pane or the tab, and stays the same while the keyboard is in the command bar.
- The bar always shows the exact count. Target panes are marked, and so are the tabs that contain one, including the selected tab.
- Default is "Active session". The choice resets when the app restarts.
- Sending to more than 5 sessions asks first, and shows the targets and the full text, which can be edited there. Exactly the text that is shown gets sent, by the same rules as from the box, and the history keeps it. Canceling sends nothing and leaves the box as it was. Only connected sessions count.
- In the questions before pasting and sending, the keyboard starts on a button: Enter pastes, but cancels sending. In the text, Enter starts a new line.
- Only connected sessions receive the text. Afterward the status bar reports "Sent to 7 of 8" and names those skipped.
- History is kept in memory only, because commands may contain secrets.
- Mirroring every keystroke live is not in v1.

## 9. Tests

- Every section from 11 to 17 lists what must be tested there.
- Unit tests in `core`: storage round trip, damaged and newer files, folder move rules, inheritance of credentials and logging (several levels, override, off below on, after a move), vault (wrong password, changed bytes, changed header), known-hosts cases from section 6, log cleaning, file name cleaning, target selection.
- Integration tests run a `russh` test server inside the test process: password, key, keyboard-interactive, wrong password, changed host key, sudden disconnect, resize, large output.
- One manual check per release against a real OpenSSH server with `vim`, `htop` and `tmux`.

## 10. Design

`design/main-window.png` (light) and `design/main-window-dark.png` are the reference for layout, spacing and color. `design/settings.png`, `design/connection.png` and `design/netbox-server.png`, each also with `-dark`, show the configuration windows. `design/tree-marks.png`, `design/all-settings.png` and `design/folder.png`, also with `-dark`, show where settings come from (section 11); they still call the window "Settings hierarchy" by its earlier name "All settings". Follow their structure with GTK widgets; it does not need to match to the pixel.

Top row, in one line: logo and name, menu bar (`gtk::PopoverMenuBar`), then Command bar, Quick connect and theme. Quick connect has the color of the main button, and its tooltip explains it and shows its keys.

Above the tree, in one row: the search field, then New connection and New folder as icon buttons of the same size. The pictures in `design/` still show New connection at the top right.

| Menu | Entries |
|---|---|
| File | New connection, New folder, Quick connect, Open selected, Close pane, Import, Export, Undo import |
| Edit | Undo, Redo, Edit selected, Templates, Highlight sets, Settings |
| View | Light or dark theme, command bar, expand all folders, collapse all folders |
| Session | Split right, Split down, Reconnect, Reconnect all in tab, Find in scrollback, Save as connection |
| Inventory | Add NetBox server, Sync now, Manage servers |
| Vault | Credentials, Lock now or Unlock |
| Help | Keyboard shortcuts, Check for updates, About Ropewalk |

Menus show the keyboard shortcut next to each entry. Entries that cannot be used right now are grayed out.

Status bar at the bottom, one line of small text: last message on the left; on the right the number of sessions logging (hidden at zero), "5 of 6 connected", and the vault state, which locks or unlocks the vault when clicked.

| Use | Light | Dark |
|---|---|---|
| Window | #E3E9EA | #142124 |
| Panels, dialogs | #F6F8F8 | #1C2C30 |
| Text / secondary text | #16272A / #4A5E62 | #E3ECEC / #A6B9BB |
| Lines | #C3CED0 | #35494D |
| Main button, open session mark | #0D5F63 | #74CBC3 |
| Selection | #CADDDE | #2B454A |
| Selected tab | #B5CFD1 | #2B454A |
| Warning | #A3271B | #FF9C8C |
| Receives commands (line and dots) | #F0B429 | #F0B429 |

With high contrast switched on in the system, these colors replace the ones above. Texts have at least 7:1 on their background, lines and the edge of the selection at least 3:1. A change applies at once.

| Use | Light | Dark |
|---|---|---|
| Window | #E3E9EA | #0B1416 |
| Panels, dialogs | #FFFFFF | #142124 |
| Text / secondary text | #000000 / #2B3A3D | #FFFFFF / #D0DBDC |
| Lines | #4A5E62 | #8CA0A3 |
| Main button, open session mark | #084548 | #8FE0D8 |
| Selection | #D3E3E4 | #1F3438 |
| Selected tab | #C4DADC | #1F3438 |
| Edge of the selection and of the selected tab | #084548 | #8FE0D8 |
| Warning | #7F1A10 | #FFB9AE |
| Lines between and on terminals | #6F8589 | #6F8589 |

- With high contrast, terminals keep their color scheme, but texts and labels in the pane headers have the text color of the terminal. Yellow keeps its meaning and color, but its dots get an outline, also the yellow line on a light terminal, and the focus outline has the color of the text.
- The terminal is dark in both themes: background #0E1B1E, text #D7E2E1.
- The tabs have round corners and stand 4 px above the panes. The color of the selected tab depends on the app theme only, whatever the color scheme of its sessions. The pictures in `design/` still show it attached to the pane and in the color of the terminal.
- Pane headers are light: 28 px high, same background as the terminal, small text, muted icons. The active pane has a brighter name.
- The buttons in a pane header are save (if the session belongs to no connection), reconnect, split right, split down and close. In a pane narrower than 260 px, reconnect is only in the menu.
- A pane that receives commands has a 2 px yellow line on top and a yellow dot before its name (tooltip "Receives commands"). Never fill the header with yellow.
- A tab with a pane that receives commands has the same yellow dot before its name, and its tooltip says "receives commands" after the name of each such pane.
- A tab with new output that was not seen yet has a small round dot (#2A8A85 in both themes) before its name, and its tooltip says "new output" after the name of the pane. A tab that waits for an answer looks different: a line at its lower edge and "waiting for you" in its title. With both dots, the yellow one comes first.
- The command bar uses the window background with a thin top line, one slim row of controls and the text box. The same yellow dot stands before "Send to".
- Yellow has one meaning: this pane, or a pane in this tab, receives what the command bar sends. Do not use it for anything else except the logo and focus outline, and do not offer it as a label color.
- Fonts: the system interface font, and the system monospace font unless the user sets another.
- Icons where the meaning is clear: split right, split down, reconnect, close, lock, theme, new connection, new folder. Each has a tooltip and an accessible name. Text buttons for Command bar and Quick connect.
- Controls in the main window and in dialogs have a short help text when hovering over them if it adds something to what is already visible: what an icon means, a key, an effect that is not obvious, a gesture such as a double-click, why a button is grayed out, or a text that is cut off. A text that only repeats the label, or an explanation that is visible next to the control, is left out. Menu entries and the text of a terminal have none. The text fits the current state. If there is a key, it follows in brackets, written as in the menus: "Split right (Shift+Ctrl+O)". Menus, help texts and the shortcut overview take the keys from one list, `shortcuts.rs`. Security notes stay visible and are never only in a help text, and help texts never contain secrets.
- State is never shown by color alone: "active", "logging" and "disconnected" also appear as text in the pane header.

### Configuration windows

These are Settings, and the windows for connections, folders, NetBox servers, groups and devices, and "Edit selected". The managers for credentials, templates, highlight sets and inventory servers have the same look, but are windows of their own. Short questions, for example about host keys, pasting or deleting, stay message dialogs.

- The categories are in a sidebar on the left, the page of the chosen one is on the right. The keyboard reaches both.
- A page has groups of rows in round boxes. Each setting is one row: its name and a short explanation on the left, the control on the right. On and off is a switch.
- The window is 820 x 600 px, or smaller if the main window is. Its size does not depend on the category or the values. It works in the smallest main window, where pages and sidebar scroll.
- Cancel is at the top left, Save at the top right. Nothing is applied before Save, also in Settings. Enter in a text field saves.
- A line at the bottom is visible in every category, but only while it has something to say: what cannot be saved, the summary of "Edit selected", or the preview of a NetBox server.
- If a value is wrong, Save is grayed out, the category has a warning sign, and the bottom line says what is wrong, with a button that goes there.
- A manager shows its list in a round box. "+" at the top left adds an entry, a click on a row or Enter opens it for editing, and a menu in each row has everything else, such as Duplicate and Delete. Its changes apply at once, so it has no Save, only the usual close button. The windows for one credential and one highlight set look like the others, but have no sidebar.
- For inherited settings, see section 11. A value that is cut off is shown in full in a help text.
- Security notes are on the page of the setting they belong to.

| Use | Light | Dark | Light, high contrast | Dark, high contrast |
|---|---|---|---|---|
| Sidebar, top and bottom line | #E3E9EA | #142124 | #E3E9EA | #0B1416 |
| Boxes with rows | #FFFFFF | #24363A | #FFFFFF | #1C2C30 |

## 11. Inherited settings

- For each setting on its own, the nearest value wins: first the item itself, then the folder above it, and so on. Values are never merged.
- "None" and "off" are real values: they stop inheritance.
- Edit dialogs show "From folder" with the inherited value in brackets, then the other choices. On inventory servers they name the group or server that the value comes from, for example "From Zurich", or say "Not set".
- Below the name of each setting, edit dialogs say where its value comes from: "Set here", "Inherited from Production" or "Not set in any folder". The sidebar shows for each category how many settings are set here, for example "1 set here", and nothing if there are none.
- The window "Settings hierarchy" shows all eight settings of one entry, in columns: name, value and origin. The origin is "Set here", the name of the folder, server or group, or "Not set" with where the value comes from then. It is opened from the panel below the tree, from the context menu, and with Alt+Enter while the tree has the focus.
  - A setting can be expanded. Then it shows every level from the outside to the entry itself, with the value set there, which ones are overridden and which one applies.
  - A click on an origin above the entry closes the window and selects that folder, server or group in the tree.
  - It changes nothing. "Edit" opens the edit window instead.
  - If the entry, or something inside it, has an open session, the window says when changes apply.
- The edit windows of folders, inventory servers and groups say for each setting how many connections or devices use it, for example "Affects 5 connections, 1 has its own", also for a setting that is not set yet. Those that have a nearer value can be listed, as folder or group if it is set there. A group counts in all places where it appears. There is no such line if nothing is inside, for new entries, for templates and in "Edit selected".
- An origin is shown by its name, or by its path if another level around the entry has the same name. Its tooltip always has the path.
- Changes apply the next time a session connects. Open sessions keep what they started with. Label, colors and highlighting are the exception: they change at once.
- Write this once in `core`, generic over the setting, and use it everywhere.

Test: several levels, override, "none" below a value, after a move, top-level items, NetBox groups.

## 12. Connecting

### Quick connect
- A small dialog for `user@host:port`, also with IPv6 in brackets, plus the login to use: ask (default), SSH agent, or a credential. Nothing is saved. With a credential, its user name is used and the dialog says so. The user name can be left out, except with the agent.
- `ropewalk user@host` on the command line does the same.
- Several hosts can be given on the command line. Each opens in its own tab and connects at once, like connections from the tree (section 6). A key file given with `-i` applies to all of them.
- A session that belongs to no connection yet can be saved as one: with the button in its header, a screen with a plus and the text "Save" (only the icon in a narrow pane), with "Save as connection" in the Session menu for the active session, and in the menu of a tab for the active session of that tab. For other sessions the button is hidden and the entries are grayed out. The dialog contains host, port, login and the user name, also if it was typed at login. A typed password is never taken over. The session stays open and belongs to the new connection. A key file given with `-i` is not taken over; the dialog says that it needs a credential.

### SSH agent
- Uses the agent at `SSH_AUTH_SOCK`. If there is none, say so clearly.
- With a key fingerprint set, only that key is tried. Without one, at most 5 keys, because servers stop after a few failed attempts.
- Works without unlocking the vault, since no secret is stored.
- Agent forwarding is not in v1.

### Jump hosts
- A jump host is a saved local connection. Its own jump host setting applies too, so chains are possible, up to 5 hops.
- Refuse loops when saving, and name the connections involved. A connection that would inherit itself as jump host connects directly.
- Built with `channel_open_direct_tcpip` on the first connection and `connect_stream` for the next one inside it.
- Every hop checks its own host key and uses its own login. Dialogs always say which hop is asking.
- One connection to a jump host is shared by all sessions that need it, so a one-time code is asked only once. It closes 60 seconds after the last session.
- If the jump host drops, all sessions behind it report that as the reason.
- Error messages name the hop that failed.

### Algorithms
- Key exchange, host key types, encryption and integrity checks. Ropewalk lists every method that its build of `russh` supports, except "none", and each can be allowed on its own.
- Each has one of four levels, shown as text and not only by color, with a short reason where needed:
  - **strong**: state of the art
  - **acceptable**: no practical attack is known, but it is older or has less margin: 2048-bit group 14 and group exchange with SHA-256, RSA host keys with SHA-2, HMAC-SHA2 without `etm`
  - **weak**: outdated, such as SHA-1 and CBC mode
  - **insecure**: within reach of a strong attacker: `diffie-hellman-group1-sha1`
- There is a ready-made choice for each level, which allows that level and all better ones, also methods that later versions add. "Strong and acceptable" is the default. An own selection starts with the choice made before it. It is a fixed list and replaces an inherited one as a whole, like every setting. It needs at least one method of each kind.
- Stronger methods are offered first, so a weak one is used only if the server supports nothing better.
- `ssh-rsa` also decides whether an RSA key may sign a login with SHA-1.
- Each jump host uses its own setting. Quick connect uses "strong and acceptable".
- If there is nothing in common, the message names what the server offers, how secure each is, and where to allow it. The names come from the server, so they are cleaned and limited.
- The dialog warns when weak or insecure methods are selected, and the import names the entries that allow them.

### Commands after login
- Lines sent as if typed, once the shell is ready: after its first output followed by 500 ms of silence, at the latest after 5 seconds. Also after a reconnect.
- The dialog warns that these lines are stored unencrypted and must not contain passwords.

Test: every algorithm on its own against the test server, allowed and not allowed, nothing outdated by default, address parsing, loop detection, chain of two hops against the test server, wrong host key on the second hop, dropped jump host, agent without keys.

## 13. Appearance

### Labels and colors
- A label is a short text with a color, for example "PRODUCTION" in red. It appears in the pane header and as a thin mark on the tab and in the tree. The text is required, so the meaning never depends on color alone.
- Label colors: red, orange, green, teal, blue, purple, gray.
- Terminal color schemes: Ropewalk dark (default), Ropewalk light, black and white, black and green, and black and yellow. The last three are named after the background and the text; the other terminal colors stay distinct, so red is still red. The former high-contrast scheme is read as black and white. Own schemes are not in v1.

### Keyword highlighting
- A highlight set is a named list of rules: text or regular expression, whole word, match case, text color, background color, bold. The first matching rule wins.
- One set called "Cisco IOS XE" is included: port and neighbor states, log messages by level, counters that are not 0, power and temperature, answers to wrong commands, and the prompt in a different color for user, privileged and configuration mode. It is not assigned to anything by default.
- The included set is there as long as there is no `highlights.toml`. Existing files are never changed by a new version.
- A button in the list of highlight sets restores the included set as it is in the installed version. A deleted set is added again. For a changed or renamed one, the user chooses: replace it, so that everything using it keeps it, or add the original as a copy. Other sets are never changed. If the name is taken, the restored set gets a number after its name.
- A rule without colors is allowed. Placed first, it keeps others from coloring harmless uses of a word, for example "directly connected".
- The rule editor shows the result on sample text and rejects invalid expressions.
- VTE cannot color matches permanently, so color codes are inserted into the output before `feed()`:
  - Parse the output with `vte_parser` to know the current colors, the cursor movement and whether a full-screen program is active.
  - After a match, restore exactly the colors that were active before.
  - Do nothing in the alternate screen (`vim`, `htop`) and on lines where the cursor was moved.
  - Text can arrive in pieces. Hold back an unfinished word for at most 20 ms, then show it as it is.
- Only the display changes. Logs and copied text stay untouched.
- Use the `regex` crate, which cannot hang on a bad expression. Limit the size of compiled expressions.

Test: match across two chunks, match inside colored text, alternate screen untouched, output without a match is byte-identical, 200 MB of output stays fluent.

## 14. Templates and editing many

### Templates
- A template stores a name, port, connection settings and notes. New connection offers "Start from template".
- The values are copied. Later changes to the template do not affect existing connections.
- "Save as template" is available on each connection.
- Deleting a credential or highlight set in use changes templates like connections. A deleted jump host stays in a template, because undo does not cover templates: a connection made from it cannot be saved until another jump host is chosen.

### Editing many
- "Edit selected" works on several connections and folders. It offers folder, port and all connection settings, except an own login.
- Every field starts at "Leave unchanged". Before saving, the dialog states what will change on how many items.
- One undo step reverses the whole change.
- NetBox devices cannot be part of it.

Test: mixed selection, unchanged fields stay, undo restores everything.

## 15. Remote inventory: NetBox

### Sources
NetBox is the only source in v1. The rest of the app does not depend on it, so that others, for example Infrahub, can be added later.

- A source is a module in `core` that implements the trait `Source` in `inventory/source.rs` and is named in `Sources::new`. Sources are built in. Nothing is loaded while the app runs, because loaded code could read the vault.
- A source gives its key and name, the settings of a new server, its shape (kinds of devices, tree levels, filters) and two ways to read: the catalog (version, groups and values to choose from) and the devices. It only gets the server, its token and nothing else.
- The shape may only be known after connecting, and may differ between two servers, for systems whose users define the data model. It is stored with the last state.
- IDs are texts. A reference to an object is always server, object type and ID, and never has a NetBox type in it. This is also true for settings on groups and for the origin of copied devices.
- Tree, filters, preview, dialog, storage, search and copying only use the neutral model in `inventory`. They must not name NetBox, except in texts that show the name of the source.
- Every source only reads and never changes anything on the server. The token only goes to the configured scheme, host and port. The rules under "Safety" apply to every source. Cleaning names, applying the filters again and removing duplicates is done for all of them in one place.
- A server whose source this version does not know stays in the file and cannot be read. A filter that the server does not have is an error and is never ignored.

### Principle
NetBox decides which devices exist, what they are called, their address and where they are. Ropewalk shows this and never changes it. It sends only `GET` requests.

### Servers
- Any number of NetBox servers can be added, each with a name, address, API token, filters and grouping. Each is its own section in the tree, with a lock icon and the time of the last sync.
- The token is stored in the vault. Recommend a token without write permission.
- Support NetBox 4.7 or newer. An older version is refused with a message that names both versions. Send tokens starting with `nbt_` as `Authorization: Bearer`, older ones as `Authorization: Token`. The old kind is due to disappear with NetBox 5.0.
- "Test connection" shows the NetBox version and the number of matching devices, or a clear reason for the failure: address, certificate, token, permission.
- Certificates are always checked. An own CA file can be set per server. There is no option to ignore certificate errors. Plain `http://` needs an extra confirmation, because the token is then readable on the network **[assumed]**.
- Connect directly. Proxy settings of the system are ignored, since proxy support is not in v1.
- Do not follow redirects. Use a "next page" address only if it has the same scheme, host and port as the server, so the token never goes elsewhere.

### Filters
What is synced can be limited by: device type, manufacturer, role, platform, region, site group, site, location, tenant, tag, status and device or virtual machine.

- Several values in one filter mean "any of these"; different filters must all match. For tags use `tag_id__any`, since plain repeated tags mean "all of these" in NetBox.
- Regions, site groups, locations, roles and platforms are nested in NetBox. Choosing one includes everything below it.
- The status choices are the standard ones of NetBox. Own status values cannot be chosen, because NetBox only lists them through an `OPTIONS` request.
- Choices are loaded from NetBox and searchable. IDs are used in the request, names are shown.
- Devices and virtual machines are both included by default; virtual machines can be switched off per server. They come from `/api/dcim/devices/` and `/api/virtualization/virtual-machines/`.
- Filters that do not exist for virtual machines (device type, manufacturer, location, rack) apply to devices only, and the dialog says so.
- Other defaults: status active, only with a primary IP address **[assumed]**.
- "Hide empty groups" is on by default. When it is off, groups from NetBox without a matching device are shown too.
- A preview in the bottom line of the dialog shows the result and follows every change, for example "142 devices and 38 virtual machines in 12 groups".
- Real servers have long lists of roles and types. Show the chosen values as removable tags with a search field, not all values at once as in the picture.
- Apply the filters again to the received data, in case a NetBox version ignores one.

### Groups
- The tree levels are chosen for each server on its own, in any combination: only site, region and location, all of them, or none (then a flat list).
- Available levels: region (nested), site group (nested), site, location (nested), rack, role, manufacturer, device type, platform, tenant. Default: region, site, location. Roles and platforms are shown flat, with the value of the device itself.
- Levels always appear in this order, so only the choice is needed, not a sorting.
- Changing the levels does not need a new sync, since the stored state holds all of them.
- Settings on a group are stored by the NetBox object (for example site 12). They come back when its level is switched off and on again, and apply wherever that object appears.
- Devices without a value for a level appear one level higher.

### Devices
- Name: device name, otherwise device type with its ID. Address: primary IP without the prefix length; can be switched to the device name (for DNS) per server. Port 22 unless set on the server.
- Names, folders and addresses from NetBox cannot be edited, moved or deleted. Those actions are absent, and the selected item's panel says "Managed in NetBox" with a link that opens the device there.
- Connection settings (login, logging, jump host and so on) can be set on the server, on each of its groups and on single devices and virtual machines. They are stored locally, next to the NetBox ID (for devices also the object type), and are never sent to NetBox. The dialog says this.
- Settings on a device win over those of its groups and the server. They stay when the device gets another name or place in NetBox.
- A deleted jump host stays in the settings of a server, group or device, because undo does not cover them. Its devices refuse to connect, with a clear message, until the deletion is undone or another jump host is chosen. They never connect directly instead.
- Settings are changed on one device at a time. "Edit selected" does not include NetBox devices (section 14).

### Copy to the local inventory
- "Copy to local inventory" in the context menu, or drag the device onto a local folder. Works for several devices and for whole groups; for a group, the dialog asks whether to create its folders too.
- The copy is an ordinary local connection: fully editable and not changed by later syncs. It keeps the settings made on the device itself. Login and all other settings are "from folder", so they come from the target folder. Settings of its NetBox groups and server are not copied. If the jump host set on a device no longer exists, nothing is copied and the message names the device.
- The copy remembers its origin. In NetBox sections, copied devices are marked "in local", and copying again asks first.

### Sync
- By hand, and at start when the vault is unlocked. Optionally every 15 minutes to 24 hours (off by default). Runs in the background.
- Use `limit=500` and follow the pages. Request only the needed fields with `fields=`. Retry with growing pauses on 429 and 5xx, at most 3 times.
- Replace the stored state only after a complete sync. After a failure the last state stays visible, with its age and the reason.
- Devices removed from NetBox disappear after the next complete sync. Open sessions and local copies are not affected. Settings on groups and devices that disappeared are kept for 90 days in case they return.
- After a sync, show "3 new, 1 removed, 2 changed".
- Without a network the last state still works for connecting.

### Safety
- Treat everything from NetBox as untrusted: check addresses, remove control characters from names, limit lengths and response size (50 MB per page). Never put such text into a shell or into commands after login.
- Never write tokens to logs, error messages or exports without encryption.

Test with `wiremock`: several pages, both token kinds, page address on another host, redirect, 401, 403, 429, 500 in the middle of a sync, unnamed device, device without an address, virtual machines, every single level and several combinations, no level, nested regions, empty groups on and off, hostile names, two servers with the same IDs.

## 16. Import and export

### Export
- Choose what to include: all or selected local folders, templates, highlight sets, NetBox servers, settings. Credentials and NetBox tokens are a separate choice and off by default.
- **With credentials or tokens the file is always encrypted.** There is no way around it.
- Without them, encryption is the default but can be switched off. The dialog then says that the file shows server names, addresses, user names and commands after login.
- Encryption uses a passphrase entered twice, at least 12 characters, not the master password. Same method and header checks as the vault (section 5), with its own file type marker. File name ends in `.ropewalk`; unencrypted exports are `.toml`.
- Exporting credentials asks for the master password again.
- With selected folders, the folders around them are included as well, because settings are inherited from them, but nothing else in those. Only credentials that the exported entries use are included. Own logins are treated like credentials: they are only in the file if credentials are included, and only those of exported entries. Jump hosts that are not in the file are named.
- The size of the window, the width of the tree, open folders and the height of the command bar belong to the computer and are not exported.
- Private key files are never included. The export lists which key files the credentials refer to.
- Files are created with mode 0600.

### Import
- First show what is in the file: new, identical and conflicting items. Nothing is changed before confirming.
- Conflicts (same ID, different content) can be decided together or one by one: keep mine, use the imported one, keep both.
- Another position in the tree alone is not a conflict. With "keep both", the imported one gets a new ID and "(imported)" after its name, and other imported entries that refer to it follow. Tokens and settings cannot be kept twice.
- "Replace everything" is a separate choice and asks again. It replaces only the kinds of data that the file contains. Own logins of entries that stay are kept.
- Before each import, save a copy of the files that it changes. "Undo import" in the File menu restores it, also after a restart, until the next import. If those files were changed since, it says that these changes will be lost. Changing the master password deletes a copy that contains the vault, and then the import can no longer be undone.
- If a file cannot be written, all are put back.
- Commands after login from an import are listed and stay switched off until confirmed, in the import dialog or later in the edit dialog, because they run on servers. While they are off nothing is sent, also no commands from a folder further up. Lines that are set in the same place already count as confirmed.
- If the import changes the scheme, host or port of a NetBox server, its saved token is deleted, unless the file brings one.
- NetBox servers without a token ask for one at the next sync.
- A damaged file, a wrong passphrase or a newer version gives a clear message and changes nothing.

Test: round trip with and without credentials, no secret readable in the encrypted file, a plain export contains no secret, wrong passphrase, damaged file, each conflict choice, undo, file from a newer version, failed import, commands stay off, token not sent to a changed address.

## 17. New releases

- At the first start, Ropewalk asks once whether it may look for new versions. Without a yes, nothing is sent. The settings can change it.
- Then it asks GitHub for the latest release at most once a day. Drafts and pre-releases do not count. After a failure it tries again an hour later, without a message.
- The request does not contain the version or anything about the user. It uses `https` only and ignores the proxy settings of the system.
- A newer version is announced once, by a notification of the desktop that opens the download page, and in the status bar. Ropewalk never downloads or installs anything.
- "Check for updates" in the Help menu and "Check now" in the settings look right away and show the result, also if the daily check is off.
- The choice belongs to the computer and is not exported.
- The answer is untrusted input: limited in size, and only a valid version number is shown.
- `--no-default-features` builds Ropewalk without all this, for packages that are updated in another way.

Test: comparing versions, strange answers, one check a day, no version in the request, errors of the server.
