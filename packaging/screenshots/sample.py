"""Writes invented settings for the screenshots. Usage: sample.py HOME VAULT_TOOL"""

import json
import subprocess
import sys
import uuid
from pathlib import Path

import paramiko

HOME, VAULT_TOOL = Path(sys.argv[1]), sys.argv[2]
CONFIG = HOME / ".config/ropewalk"
HOSTS = ["web-01", "web-02", "web-03", "db-01", "db-02", "backup-01", "build-box"]


def sample_id(name):
    return str(uuid.uuid5(uuid.NAMESPACE_DNS, name))


NETBOX, LOGS = sample_id("netbox"), sample_id("server logs")

for folder in [CONFIG, HOME / ".config/gtk-4.0", HOME / ".ssh"]:
    folder.mkdir(parents=True, mode=0o700)
vault = [VAULT_TOOL, HOME / ".local/share/ropewalk", NETBOX]
answer = subprocess.run(vault, stdout=subprocess.PIPE, text=True, check=True).stdout
credentials = dict(line.split("=") for line in answer.split())

folders, connections, positions = [], [], {}


def entry(kind, name, parent, settings, extra=""):
    position = positions[parent] = positions.get(parent, -1) + 1
    lines = [f"[[{kind}]]", f'id = "{sample_id(name)}"', f'name = "{name}"']
    if parent:
        lines.append(f'parent = "{sample_id(parent)}"')
    lines += [f"position = {position}", extra]
    if settings:
        lines += [f"[{kind}.settings]", *settings]
    return "\n".join(lines) + "\n"


def folder(name, parent=None, *settings):
    folders.append(entry("folder", name, parent, settings))


def connection(name, parent, *settings):
    host = f'host = "{name}.example.net"'
    connections.append(entry("connection", name, parent, settings, host))


def login(user):
    return f'login = {{ method = "credential", id = "{credentials[user]}" }}'


def label(text, color):
    return f'label = {{ shown = {{ text = "{text}", color = "{color}" }} }}'


highlight = f'highlight = {{ set = "{LOGS}" }}'
folder("Production", None, login("deploy"), label("PRODUCTION", "red"), highlight)
folder("Zurich", "Production")
folder("Web servers", "Zurich")
connection("web-01", "Web servers", 'logging = "plain"')
connection("web-02", "Web servers")
connection("web-03", "Web servers")
folder("Databases", "Zurich")
connection("db-01", "Databases")
connection("db-02", "Databases", 'login = { method = "ask", user = "postgres" }')
folder("Geneva", "Production")
connection("backup-01", "Geneva")
folder("Office network")
for name in ["printer-gw", "wifi-01", "office-sw-01"]:
    connection(name, "Office network")
folder("Lab", None, login("admin"), label("LAB", "teal"), highlight)
connection("build-box", "Lab")
(CONFIG / "connections.toml").write_text("\n".join(["version = 1", *folders, *connections]))

(CONFIG / "highlights.toml").write_text(f"""version = 1
[[set]]
id = "{LOGS}"
name = "Server logs"
[[set.rule]]
pattern = "ERROR"
whole_word = true
text = "bright-red"
bold = true
[[set.rule]]
pattern = "WARN"
whole_word = true
text = "yellow"
[[set.rule]]
pattern = "^active$"
regex = true
text = "green"
""")

(CONFIG / "inventories.toml").write_text(f"""version = 1
[[server]]
id = "{NETBOX}"
source = "netbox"
name = "NetBox HQ"
address = "http://netbox.example.net"
levels = ["region", "site", "location"]
[server.filters.chosen]
status = [{{ id = "active", name = "Active" }}]
role = [
    {{ id = "1", name = "Switch" }},
    {{ id = "2", name = "Router" }},
    {{ id = "3", name = "Server" }},
]
""")

open_folders = ["Production", "Zurich", "Web servers", "Databases", "Lab"]
steps = [["region", "1"], ["region", "2"], ["site", "2"], ["location", "1"]]
groups = "".join(
    f'[[window.open_groups]]\nserver = "{NETBOX}"\nsteps = {json.dumps(steps[:end])}\n'
    for end in range(1, len(steps) + 1)
)
(CONFIG / "settings.toml").write_text(f"""version = 1
[window]
width = 1360
height = 900
open_folders = {json.dumps([sample_id(name) for name in open_folders])}
{groups}
[vault]
lock_after_minutes = 0
[appearance]
theme = "light"
[updates]
look = false
""")

(HOME / ".config/gtk-4.0/settings.ini").write_text(
    "[Settings]\ngtk-font-name=Inter 11\ngtk-enable-animations=false\ngtk-cursor-blink=false\n"
)

key = paramiko.RSAKey.generate(2048)
key.write_private_key_file(str(HOME / "hostkey"))
known = [f"{name}.example.net ssh-rsa {key.get_base64()}\n" for name in HOSTS]
(HOME / ".ssh/known_hosts").write_text("".join(known))
