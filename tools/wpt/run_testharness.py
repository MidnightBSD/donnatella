#!/usr/bin/env python3
"""Run WPT testharness.js tests through donnatella-dump.

    python3 -I tools/wpt/run_testharness.py WPT_ROOT DUMP OUT.tsv DIR...

Serves WPT_ROOT on a local port (including the .any.js and .window.js page
wrappers that wptserve would generate) and runs each test with
`donnatella-dump --run-scripts --fetch`. OUT.tsv holds one line per file:
path, passed/total, harness status, and the failing subtests as JSON.
Tests needing wptserve's Python handlers or substitutions are not run.
"""
import concurrent.futures
import functools
import html
import http.server
import json
import pathlib
import re
import subprocess
import sys
import threading

# a test that never finishes is given up after 40% of testharness's own limit,
# so that the subtests that did run are still reported
REPORT = b"""setup({timeout_multiplier: 0.4});
add_completion_callback(function (tests, status) {
  var pass = 0, fail = [];
  for (var t of tests) {
    if (t.status === 0) pass++;
    else fail.push([String(t.name).slice(0, 160), String(t.message).slice(0, 200)]);
  }
  console.log('WPTRESULT ' + pass + ' ' + tests.length + ' ' + status.status + ' ' +
              JSON.stringify(fail.slice(0, 60)));
});"""

WRAPPED = (".any.js", ".window.js")
TIMEOUT = 8
LONG_TIMEOUT = 90  # tests that declare <meta name=timeout content=long>


def wrapper(script):
    """The page wptserve builds around a .any.js or .window.js test."""
    source = script.read_text(errors="replace")
    head = ['<!doctype html><meta charset=utf-8>']
    meta = re.findall(r"^// META: (\w+)=(.*)$", source, re.M)
    for key, value in meta:
        if key == "title":
            head.append("<title>%s</title>" % html.escape(value))
    if script.name.endswith(".any.js"):
        head.append("<script>self.GLOBAL={isWindow:()=>true,isWorker:()=>false,"
                    "isShadowRealm:()=>false};</script>")
    head.append('<script src="/resources/testharness.js"></script>')
    head.append('<script src="/resources/testharnessreport.js"></script>')
    for key, value in meta:
        if key == "script":
            head.append('<script src="%s"></script>' % html.escape(value))
    head.append('<div id=log></div><script src="%s"></script>' % html.escape(script.name))
    return "".join(head).encode()


class Handler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, kind, body):
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path = self.path.split("?")[0]
        if path == "/resources/testharnessreport.js":
            return self.reply("text/javascript", REPORT)
        for suffix in WRAPPED:
            page = suffix[:-2] + "html"
            if path.endswith(page):
                script = pathlib.Path(self.translate_path(path[:-4] + "js"))
                if script.is_file():
                    return self.reply("text/html", wrapper(script))
        super().do_GET()


def tests(root, directory):
    skip = {"support", "resources", "tools", "crashtests"}
    for path in sorted((root / directory).rglob("*")):
        if skip & set(path.relative_to(root).parts[:-1]) or not path.is_file():
            continue
        name = path.name
        if any(mark in name for mark in (".sub.", ".https.", ".h2.", "-manual", ".worker.", ".serviceworker.")):
            continue
        if name.endswith(WRAPPED):
            scope = re.search(r"^// META: global=(.*)$", path.read_text(errors="replace"), re.M)
            if name.endswith(".any.js") and scope and not {"window", "!default"} & set(
                    s.strip() for s in scope[1].split(",")) - {"!default"}:
                continue
            yield path.relative_to(root).as_posix()[:-2] + "html"
        elif path.suffix in (".html", ".htm", ".xhtml", ".xht"):
            if "testharness.js" in path.read_text(errors="replace"):
                yield path.relative_to(root).as_posix()


def run(dump, root, port, test):
    path = root / test
    if not path.is_file():
        path = path.with_suffix(".js")
    source = path.read_text(errors="replace")
    long = re.search(r"timeout[\"']?\s+content=[\"']?long|^// META: timeout=long", source, re.M)
    url = "http://127.0.0.1:%d/%s" % (port, test)
    limit = LONG_TIMEOUT if long else TIMEOUT
    try:
        done = subprocess.run([dump, "--run-scripts", "--wait", str(int(limit * 1000)), "--fetch", url],
                              capture_output=True, timeout=limit + 12)
    except subprocess.TimeoutExpired:
        return test, None, "timeout", ""
    out = (done.stdout + done.stderr).decode(errors="replace")
    result = re.search(r"WPTRESULT (\d+) (\d+) (\d+) (\[.*\])", out)
    if result:
        passed, total, status, failures = result.groups()
        return test, (int(passed), int(total)), "h" + status, failures
    if "panicked at" in out:
        kind = "panic"
    else:
        kind = "no-result"
    error = re.search(r"(?:console\.error\]|panicked at)\s*([^\n]*\n?[^\n]*)", out)
    return test, None, kind, json.dumps(" ".join(error[1].split())[:300] if error else "")


def main():
    if len(sys.argv) < 5:
        sys.exit(__doc__)
    root, dump, out = pathlib.Path(sys.argv[1]).resolve(), sys.argv[2], sys.argv[3]
    server = http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), functools.partial(Handler, directory=str(root)))
    server.daemon_threads = True
    server.handle_error = lambda *args: None
    threading.Thread(target=server.serve_forever, daemon=True).start()
    found = [test for directory in sys.argv[4:] for test in tests(root, directory)]
    results = []
    # written as they arrive, so an interrupted run still says something
    with concurrent.futures.ThreadPoolExecutor(8) as pool, open(out, "w") as report:
        one = functools.partial(run, str(pathlib.Path(dump).resolve()), root, server.server_port)
        for future in concurrent.futures.as_completed([pool.submit(one, test) for test in found]):
            test, score, status, failures = future.result()
            results.append((test, score, status, failures))
            shown = "-" if score is None else "%d/%d" % score
            report.write("%s\t%s\t%s\t%s\n" % (test, shown, status, failures))
            report.flush()
    totals = {}
    for test, score, status, _ in results:
        parts = test.split("/")
        key = "/".join(parts[:2]) if parts[0] in ("html", "fetch") else parts[0]
        t = totals.setdefault(key, [0, 0, 0, 0, 0])
        t[0] += 1
        if score:
            t[1] += 1
            t[2] += score[0] == score[1] and status == "h0"
            t[3] += score[0]
            t[4] += score[1]
    totals["TOTAL"] = [sum(column) for column in zip(*totals.values())]
    print("%-22s %6s %8s %8s %16s" % ("directory", "files", "reported", "all-pass", "subtests"))
    for key, (files, reported, clean, passed, total) in totals.items():
        print("%-22s %6d %8d %8d %16s" % (key, files, reported, clean, "%d/%d" % (passed, total)))


if __name__ == "__main__":
    main()
