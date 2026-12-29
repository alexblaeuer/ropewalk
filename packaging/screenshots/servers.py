"""Plays the SSH servers and the NetBox of the screenshots. Everything is invented.

It accepts any password, so it must only run in the container of take.sh, which has
no network. Usage: servers.py HOSTKEY NAME...
"""

import json
import socket
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse

import paramiko

KEY = paramiko.RSAKey(filename=sys.argv[1])
NAMES = sys.argv[2:]

# NetBox

ROLES = {1: "Switch", 2: "Router", 3: "Server"}
SITES = {1: ("Basel Office", "bsl", 2), 2: ("Zurich DC", "zrh", 2), 3: ("Berlin Office", "ber", 3)}
REGIONS = {1: ("Europe", None), 2: ("Switzerland", 1), 3: ("Germany", 1)}
ROOMS = {1: "Room 1", 2: "Room 2"}


def link(number, name):
    return {"id": number, "name": name}


def device(number, name, site, role, room=None, net="192.0.2"):
    return {
        "id": number,
        "name": name,
        "status": {"value": "active"},
        "primary_ip4": {"address": f"{net}.{number}/24"},
        "role": link(role, ROLES[role]),
        "site": link(site, SITES[site][0]),
        "location": link(room, ROOMS[room]) if room else None,
        "tags": [],
    }


def devices():
    places = [("core", 2, 2, 1, 2), ("acc", 2, 54, 2, 1), ("srv", 2, 24, 2, 3)]
    places += [("acc", 1, 24, None, 1), ("acc", 3, 38, None, 1)]
    number = 0
    for kind, site, count, room, role in places:
        for index in range(1, count + 1):
            number += 1
            yield device(number, f"{SITES[site][1]}-{kind}-{index:02}", site, role, room)


DATA = {
    "dcim/regions/": [
        link(i, name) | {"parent": parent and link(parent, REGIONS[parent][0])}
        for i, (name, parent) in REGIONS.items()
    ],
    "dcim/sites/": [
        link(i, name) | {"region": link(region, REGIONS[region][0])}
        for i, (name, _, region) in SITES.items()
    ],
    "dcim/locations/": [link(i, name) | {"site": link(2, "Zurich DC")} for i, name in ROOMS.items()],
    "dcim/device-roles/": [link(i, name) for i, name in ROLES.items()],
    "dcim/devices/": list(devices()),
    "virtualization/virtual-machines/": [
        device(i, f"zrh-vm-{i:02}", 2, 3, net="198.51.100") for i in range(1, 39)
    ],
}


class NetBox(BaseHTTPRequestHandler):
    def do_GET(self):
        path = urlparse(self.path).path.removeprefix("/api/")
        answer = {"next": None, "results": DATA.get(path, [])}
        if path == "status/":
            answer = {"netbox-version": "4.7.8"}
        body = json.dumps(answer).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


# SSH

LOGS = {
    "web-01": [
        "09:41:02 INFO  GET /status 200 in 12 ms",
        "09:41:05 INFO  GET /orders 200 in 48 ms",
        "09:41:09 WARN  cache is 91% full",
        "09:41:14 INFO  GET /status 200 in 11 ms",
    ],
    "web-02": [
        "09:41:01 INFO  GET /orders 200 in 51 ms",
        "09:41:06 INFO  GET /status 200 in 13 ms",
        "09:41:11 INFO  POST /orders 201 in 86 ms",
        "09:41:15 INFO  GET /status 200 in 12 ms",
    ],
    "web-03": [
        "09:41:03 INFO  GET /status 200 in 14 ms",
        "09:41:07 WARN  db-01 answers slowly (1.8 s)",
        "09:41:10 ERROR POST /orders 504 after 5 s",
        "09:41:13 INFO  retry: POST /orders 201",
    ],
}


def run(name, command):
    if command == "systemctl is-active nginx":
        return ["active"]
    if command == "uptime -p":
        return ["up 6 days, 22 hours" if name == "web-03" else "up 5 weeks, 6 days, 3 hours"]
    if command == "tail -n 4 shop.log":
        return LOGS.get(name, [])
    return [f"{command.split()[0]}: command not found"] if command else []


class Login(paramiko.ServerInterface):
    user = ""

    def check_auth_password(self, username, password):
        self.user = username
        return paramiko.AUTH_SUCCESSFUL

    def get_allowed_auths(self, username):
        return "password"

    def check_channel_request(self, kind, chanid):
        return paramiko.OPEN_SUCCEEDED

    def check_channel_pty_request(self, *_):
        return True

    def check_channel_shell_request(self, channel):
        return True

    def check_channel_window_change_request(self, *_):
        return True


def serve(connection, name):
    transport, login = paramiko.Transport(connection), Login()
    transport.add_server_key(KEY)
    transport.start_server(server=login)
    channel = transport.accept(30)
    if channel is None:
        return
    prompt = f"\x1b[32m{login.user}@{name}\x1b[0m:\x1b[34m~\x1b[0m$ "
    time.sleep(0.3)
    channel.sendall(prompt.encode())
    line = ""
    while data := channel.recv(1000):
        for key in data.decode(errors="ignore"):
            if key in "\r\n":
                output = "".join(f"{text}\r\n" for text in run(name, line.strip()))
                line = ""
                channel.sendall(f"\r\n{output}{prompt}".encode())
            elif key >= " ":
                line += key
                channel.sendall(key.encode())


def listen(address, name):
    server = socket.create_server((address, 22))
    while True:
        threading.Thread(target=serve, args=(server.accept()[0], name), daemon=True).start()


for at, name in enumerate(NAMES):
    threading.Thread(target=listen, args=(f"127.0.0.{10 + at}", name), daemon=True).start()
ThreadingHTTPServer(("127.0.0.1", 80), NetBox).serve_forever()
