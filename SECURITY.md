# Security

Ropewalk handles passwords, private keys and SSH sessions, so reports about security problems are very welcome.

## Report a problem

**Please do not open a public issue.** Report it privately on GitHub: [Report a vulnerability](https://github.com/alexblaeuer/ropewalk/security/advisories/new). Only you and the maintainer can see the report.

Helpful details are:

- the version of Ropewalk (**Help > About Ropewalk**) and your distribution
- what an attacker could do, and what they need for it
- the steps to reproduce it

Never include real passwords, keys, tokens, vault files or session logs. Use made-up ones instead.

Ropewalk is maintained by one person in their spare time, so there is no guaranteed response time. Once a fix is released, the problem is published as a security advisory, which names you if you like.

## Supported versions

Only the [latest release](https://github.com/alexblaeuer/ropewalk/releases/latest) gets security fixes.

## What counts

For example:

- a way to read the vault without the master password
- secrets that end up in logs, error messages, settings or unencrypted exports
- a host key that is accepted without the check, or a changed key that goes unnoticed
- a server, a NetBox answer or an imported file that can run commands on your computer or in other sessions
- a NetBox token that is sent to another address, or a request that changes something in NetBox

These are known limits, not vulnerabilities:

- Programs that run as your own user, or as root, can access Ropewalk's memory and files while the vault is unlocked.
- Session logs, and commands after login, are stored unencrypted.
- The master password cannot be recovered.

For a problem in a library that Ropewalk uses, please report it to that project. Tell us too if Ropewalk is affected.

No independent expert has reviewed the security of Ropewalk so far. The [README](README.md#security) and [SPEC.md](SPEC.md) describe how it protects your data.
