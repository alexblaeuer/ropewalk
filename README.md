# Ropewalk

An SSH session manager for the Linux desktop. Connections live in a tree of folders and open in tabs and split panes.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="screenshots/main-window-dark.png">
  <img alt="The main window with three sessions in split panes and the command bar" src="screenshots/main-window.png">
</picture>

| Settings of a folder | Where a setting comes from | Devices from NetBox |
|---|---|---|
| ![The login settings of a folder, which affect 5 connections](screenshots/folder-settings.png) | ![The settings hierarchy of a connection, with a login that overrides the one of its folder](screenshots/settings-hierarchy.png) | ![The filters of a NetBox server, with the number of devices that match](screenshots/netbox-server.png) |

- **Tree with inherited settings:** set login, logging, jump host, label or colors once on a folder.
- **Encrypted vault:** one credential for many connections, protected by a master password.
- **Tabs and split panes:** rearrange them by dragging while the sessions keep running.
- **Command bar:** send one or more lines to several sessions, and always see which ones.
- **Session logs:** as plain text or as the exact bytes.
- **Jump hosts, SSH agent, commands after login, quick connect.**
- **Labels, color schemes and highlighted words.**
- **Templates, and editing many connections at once.**
- **NetBox:** shows devices and virtual machines from one or more servers. Ropewalk only reads and never changes anything there.
- **Import and export**, encrypted whenever secrets are included.

## Install

Ropewalk needs Ubuntu 24.04 or newer, or another distribution with GTK 4.12, libadwaita 1.5 and VTE 0.76 (GTK 4 version).

```
sudo apt install ./ropewalk_0.2.0_amd64.deb
```

**Updates:** at the first start, Ropewalk asks whether it may look for new versions. If you agree, it asks GitHub once a day and notifies you. GitHub sees your IP address, but not your version. You can change this under **Edit > Settings**, or look yourself with **Help > Check for updates**. It never installs anything: download the new package from the [latest release](https://github.com/alexblaeuer/ropewalk/releases/latest) and install it in the same way.

To remove it, run `sudo apt remove ropewalk`. Your connections, vault and logs stay.

## First steps

1. **New connection** above the tree (the screen with a plus sign), or Ctrl+Shift+Q to connect without saving anything.
2. On the first connect, compare the fingerprint of the host key with that of the server before you accept it.
3. To save a login, open **Vault > Credentials**. The first credential creates the vault. **The master password cannot be recovered.**
4. Set the credential on a folder, and everything inside uses it. For a login that is needed in one place only, choose **Own login** in the settings of that connection, folder or NetBox entry instead.

From the command line:

```
ropewalk admin@server.example.net
ropewalk -i ~/.ssh/id_ed25519 admin@web-01 admin@web-02:2222
```

**Help > Keyboard shortcuts** lists all keys.

## NetBox

Add a server under **Inventory**. It must run NetBox 4.7 or newer.

**Token:** create a v2 API token with **Write enabled** off, best for a user of its own. Enter all of it, including `nbt_`. NetBox shows it only once. Old v1 tokens work too, but are due to disappear with NetBox 5.0.

**Permissions:** the user of the token needs the action **view** for these object types:

| Object types | Needed for |
|---|---|
| Region, site group, site, location, device role, platform | Every sync |
| Device, virtual machine | Every sync, unless you leave out that kind in the server's settings |
| Manufacturer, device type, tenant, tag | Only to choose values for these filters |

If a permission has constraints, for example only one site, everything else is missing in Ropewalk without a message.

## Where things are kept

| Place | Content |
|---|---|
| `~/.config/ropewalk/` | Connections, templates, highlight sets, NetBox servers and settings. No passwords or tokens |
| `~/.local/share/ropewalk/vault.bin` | Credentials, own logins and NetBox tokens, encrypted |
| `~/.local/share/ropewalk/logs/` | Session logs, not encrypted |
| `~/.cache/ropewalk/` | Last state of the NetBox servers |
| `~/.ssh/known_hosts` | Host keys, shared with OpenSSH |

For a backup, copy the first two, or use **File > Export**.

## Security

- The vault uses Argon2id and XChaCha20-Poly1305. It locks after 15 minutes without activity, unless you choose another time.
- Every host key is checked before any login data is sent, also on jump hosts. A changed key stops the connection until you decide.
- SSH methods are rated as strong, acceptable, weak or insecure, and only strong and acceptable ones are used. Under **Algorithms** in the settings of a connection, folder, NetBox group or device, you can choose another level, for example for old devices, or allow methods one by one.
- Files with a password, passphrase or token are always encrypted.
- Logs contain what servers send. That can be sensitive.
- Commands after login are stored unencrypted. Do not put passwords there.

Found a security problem? Please report it privately, as described in [SECURITY.md](SECURITY.md).

## Not included

Ropewalk does not read `~/.ssh/config` and does not look for key files by itself. This version has no port forwarding, file transfer, agent forwarding or SSH certificates.

## Known issues

Known problems and what to do about them are in [KNOWN_ISSUES.md](KNOWN_ISSUES.md), for example `--More--` at the wrong place on Cisco devices.

## Build

Rust 1.92 or newer, and on Ubuntu 24.04:

```
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev libvte-2.91-gtk4-dev
cargo run
```

Tests and checks:

```
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
cargo audit
```

The package, written to `target/deb/`, also needs `dpkg-dev` and `python3`:

```
packaging/build-deb.sh
packaging/smoke.sh      # starts the app on a virtual display; needs xvfb and dbus
```

The pictures in `screenshots/` come from the real app with invented data. `packaging/screenshots/take.sh` takes them again and says what it needs.

**Release:** set the version in `Cargo.toml`, run `cargo build` to update `Cargo.lock`, add the version to `packaging/io.github.alexblaeuer.Ropewalk.metainfo.xml`, and push a tag such as `v0.1.0`. GitHub Actions then runs the checks, builds the package and drafts a release for you to publish.

For packages that a package manager updates, `cargo build --release --no-default-features` leaves out the check for new versions.

[SPEC.md](SPEC.md) describes in detail what Ropewalk does.

## Made with AI

The code, tests and documentation of Ropewalk were written by Claude, an AI model from Anthropic, in Claude Code. The maintainer decided the scope and features, and tries the app out. Commits written this way have a `Co-Authored-By: Claude` line, and [CLAUDE.md](CLAUDE.md) has the instructions the AI works with.

## License

Copyright © 2026 Alex Bläuer

Ropewalk is free software under the [GNU General Public License](LICENSE), version 3 or later. It comes with no warranty.
