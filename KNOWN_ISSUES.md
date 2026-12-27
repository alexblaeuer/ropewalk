# Known issues

Problems that are known, and what you can do about them. Something else is wrong? Please [open an issue](https://github.com/alexblaeuer/ropewalk/issues).

## Cisco: `--More--` does not follow the size of the pane

Issue: [#4](https://github.com/alexblaeuer/ropewalk/issues/4)

Some Cisco devices take the size of the terminal only when a session opens and ignore every later change (seen with IOS XE 17.15). After you split or close panes, show the command bar or resize the window, `--More--` then still appears at the old number of lines.

- **For one session:** type `terminal length 0` to switch paging off, or for example `terminal length 30` to set the number of lines. `terminal width` does the same for the columns.
- **For every session:** add `terminal length 0` under "Commands after login" on the connection, or on a folder or group for everything in it. Other manufacturers use other commands.

Switching paging off also helps with the command bar: it sends all lines without waiting, and a device that shows `--More--` can take them as answers.
