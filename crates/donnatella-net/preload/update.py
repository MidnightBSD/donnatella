"""Regenerate hosts from Chromium's net/http/transport_security_state_static.json.

Download https://raw.githubusercontent.com/chromium/chromium/main/net/http/transport_security_state_static.json
then run python3 -I update.py path/to/transport_security_state_static.json.
Copyright 2012 The Chromium Authors. See LICENSE in this directory.
"""
import json
import re
import sys
from pathlib import Path

source = Path(sys.argv[1]).read_text().splitlines()
entries = json.loads("\n".join(line for line in source if not line.lstrip().startswith("//")))["entries"]
hosts = {}
for entry in entries:
    host = entry["name"]
    if entry.get("mode") != "force-https" or not re.fullmatch(r"[a-z0-9.-]+", host) or host in hosts:
        raise ValueError(entry)
    hosts[host] = "+" if entry.get("include_subdomains") else "="
if not hosts:
    raise ValueError("empty HSTS list")
Path(__file__).with_name("hosts").write_text("".join(hosts[h] + h + "\n" for h in sorted(hosts)))
