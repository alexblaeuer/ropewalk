# Known issues

Problems that are known, and what you can do about them. Something else is wrong? Please [open an issue](https://github.com/alexblaeuer/ropewalk/issues).

## Cisco: `--More--` does not follow the size of the pane

Issue: [#4](https://github.com/alexblaeuer/ropewalk/issues/4)

**What happens:** `--More--` appears after too many or too few lines, and long lines wrap at the wrong place. This starts when the size of a pane changes while it is connected: after splitting or closing panes, moving a divider, showing the command bar or resizing the window.

**Why:** the device takes the size of the terminal only when the session opens and ignores every later change. Ropewalk does send the new size, and a plain SSH client without Ropewalk shows the same problem. A new pane starts with the right size, but the pane that was split to make room for it keeps the old one.

To check a device, run `show terminal`, change the size of the pane, and run it again. If length and width stay the same, the device is affected.

**Which systems**

| System | Follows size changes |
|---|---|
| Cisco IOS XE 17.15.1 | No |
| Linux (Debian 13 with OpenSSH) | Yes |

Others were not tested. Results for more systems are welcome in the issue.

**What you can do**

- **Connect again:** click the round arrow at the top right of the pane, or choose Session > Reconnect. The new session uses the current size of the pane, so length and width are right again. Programs that are running in the old one may be stopped.
- **For several panes:** arrange them first, and show the command bar if you need it. Then choose Session > Reconnect all in tab (Ctrl+Shift+R).
- **Switch paging off:** `terminal length 0`. It lasts until the session ends. To have it in every session, add it under "Commands after login" on the connection, or on a folder or group for everything in it. The command differs between manufacturers.
- **Set the size by hand:** for example `terminal length 30` and `terminal width 100`.

Switching paging off does not correct the width. It does help with the command bar, which sends all lines without waiting: a device that shows `--More--` can take them as answers.
