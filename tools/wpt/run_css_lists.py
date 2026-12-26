#!/usr/bin/env python3
"""Run static css-lists WPT reftests against donnatella-dump."""

import argparse
import csv
import functools
import os
import re
import shutil
import subprocess
import threading
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from html.parser import HTMLParser
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import quote, unquote, urljoin, urlsplit

WIDTH = 800
HEIGHT = 600
SUITE = Path("css/css-lists")
DOCUMENT_SUFFIXES = {".html", ".htm", ".xht", ".xhtml", ".svg"}
FUZZY = re.compile(
    r"(?:maxDifference=)?(\d+)(?:-(\d+))?\s*;\s*(?:totalPixels=)?(\d+)(?:-(\d+))?"
)


class Metadata(HTMLParser):
    def __init__(self, path):
        super().__init__()
        self.references = []
        self.scripted = False
        self.harness = False
        self.crash = False
        self.manual = False
        self.tolerances = {}
        self.feed(path.read_text(encoding="utf-8", errors="replace"))

    def handle_starttag(self, tag, attributes):
        attrs = {name: value or "" for name, value in attributes}
        if tag == "script":
            self.scripted = True
            self.harness |= "testharness.js" in attrs.get("src", "")
        if tag == "html":
            classes = attrs.get("class", "").split()
            self.scripted |= "reftest-wait" in classes
            self.crash = "test-wait" in classes
        if tag == "link" and "href" in attrs:
            for relation in attrs.get("rel", "").lower().split():
                if relation in {"match", "mismatch"}:
                    self.references.append((relation, attrs["href"]))
        if tag == "meta" and attrs.get("name") == "flags":
            self.manual = bool({"interact", "paged"} & set(attrs.get("content", "").split()))
        if tag == "meta" and attrs.get("name") == "fuzzy":
            content = attrs.get("content", "")
            reference, separator, tolerance = content.rpartition(":")
            parsed = FUZZY.fullmatch(tolerance.strip())
            if parsed is None:
                raise ValueError(f"unsupported fuzzy metadata at {self.getpos()}: {content}")
            min_delta, max_delta, min_count, max_count = parsed.groups()
            key = reference.strip() if separator else ""
            self.tolerances[key] = (
                int(min_delta), int(max_delta or min_delta), int(min_count), int(max_count or min_count)
            )


def reference_path(test, href):
    url = urlsplit(urljoin(f"/{quote(test)}", href))
    if url.scheme or url.netloc or url.query or url.fragment:
        raise ValueError(f"unsupported reference URL: {href}")
    path = Path(unquote(url.path.lstrip("/")))
    if path.is_absolute() or ".." in path.parts:
        raise ValueError(f"reference escapes the WPT root: {href}")
    return path.as_posix()


def category(test, metadata, documents, reference_paths):
    if metadata.harness:
        return "testharness"
    if metadata.references:
        if metadata.manual:
            return "manual"
        if metadata.scripted:
            return "scripted-reftest"
        for _, href in metadata.references:
            try:
                reference = documents.get(reference_path(test, href))
            except ValueError:
                continue  # reported with the comparison
            if reference and reference.scripted:
                return "scripted-reftest"
        return "static-reftest"
    parts = Path(test).parts
    stem = Path(test).stem
    if test in reference_paths or stem.endswith(("-ref", "-notref")):
        return "reference"
    if metadata.crash or "crashtests" in parts or stem.endswith("-crash"):
        return "crashtest"
    return "manual"  # visual instructions without a reference


def read_pixels(image):
    pixels = subprocess.check_output(
        ["convert", str(image), "-background", "white", "-alpha", "remove",
         "-depth", "8", "rgb:-"],
        timeout=20,
    )
    if len(pixels) != WIDTH * HEIGHT * 3:
        raise ValueError(f"unexpected RGB buffer size for {image}: {len(pixels)}")
    return pixels


def pixel_difference(actual, reference):
    count = 0
    maximum = 0
    for i in range(0, len(actual), 3):
        if actual[i:i + 3] != reference[i:i + 3]:
            count += 1
            maximum = max(maximum, *(abs(actual[j] - reference[j]) for j in range(i, i + 3)))
    return maximum, count


class Runner:
    def __init__(self, root, binary, output, base):
        self.root = root
        self.binary = binary
        self.output = output
        self.base = base
        self.env = {**os.environ, "XDG_DATA_HOME": str(output / "data")}

    def render(self, path, directory, name, *, fixture=False):
        image = directory / f"{name}.png"
        file = Path(path) if fixture else (self.root / path).resolve()
        if not fixture and not file.is_relative_to(self.root):
            raise ValueError(f"input escapes the WPT root: {path}")
        if not file.is_file():
            raise FileNotFoundError(f"missing input: {file}")
        command = [str(self.binary), "--width", str(WIDTH), "--height", str(HEIGHT),
                   "--render", str(image)]
        if not fixture:
            command += ["--url", urljoin(self.base, quote(path))]
        if file.suffix in {".xht", ".xhtml"}:
            command += ["--mode", "xhtml"]
        cache = directory / "cache"
        with (directory / f"{name}.log").open("wb") as log:
            subprocess.run(command + [str(file)], check=True, stdout=log, stderr=log,
                           env={**self.env, "XDG_CACHE_HOME": str(cache)}, timeout=30)
        return image, read_pixels(image)

    def compare(self, index, test, metadata):
        directory = self.output / "cases" / f"{index:03}-{Path(test).stem}"
        directory.mkdir(parents=True)
        try:
            image, pixels = self.render(test, directory, "test")
            matches = []
            mismatches = []
            metrics = []
            for number, (relation, href) in enumerate(metadata.references):
                reference, ref_pixels = self.render(
                    reference_path(test, href), directory, f"ref-{number}"
                )
                difference, count = pixel_difference(pixels, ref_pixels)
                limits = metadata.tolerances.get(href, metadata.tolerances.get("", (0, 0, 0, 0)))
                min_delta, max_delta, min_count, max_count = limits
                equivalent = min_delta <= difference <= max_delta and min_count <= count <= max_count
                if relation == "match":
                    matches.append(equivalent)
                    if not equivalent:
                        subprocess.run(
                            ["compare", str(image), str(reference), str(directory / f"diff-{number}.png")],
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=20,
                        )
                else:
                    mismatches.append(not equivalent)
                metrics.append(f"{relation} {href} (max delta {difference}, pixels {count})")
            passed = (not matches or any(matches)) and all(mismatches)
            return ("pass" if passed else "fail", str(directory.relative_to(self.output)), " | ".join(metrics))
        except (ValueError, OSError, subprocess.SubprocessError) as exc:
            return ("error", str(directory.relative_to(self.output)), str(exc))

    def check_fixtures(self):
        directory = self.output / "controls"
        directory.mkdir()
        prefix = '<!doctype html><meta charset="utf-8"><style>body{font:20px Ahem}</style>'
        ordinal_style = (
            '<style>ol{padding-left:160px;list-style-type:decimal}'
            'ol,li{font:20px monospace}</style>'
        )
        items = "<li>X</li><li>X</li><li>X</li></ol>"
        pages = {
            "reversed": ordinal_style + "<ol reversed start=7>" + items,
            "ascending": ordinal_style + "<ol>" + items,
            "expected-ordinals": ordinal_style
                + "<style>li:nth-child(1)::marker{content:'7. '}"
                  "li:nth-child(2)::marker{content:'6. '}"
                  "li:nth-child(3)::marker{content:'5. '}</style>"
                + "<ol>" + items,
            "gradient": '<ul><li style="list-style:none;list-style-image:linear-gradient(blue,blue)">X</li></ul>',
            "inside": '<ol style="list-style-position:inside"><li><span style="color:red">X</span></li></ol>',
            "no-marker": '<ol style="list-style:none"><li><span style="color:red">X</span></li></ol>',
        }
        pixels = {}
        for name, html in pages.items():
            path = directory / f"{name}.html"
            path.write_text(prefix + html, encoding="utf-8")
            _, pixels[name] = self.render(path, directory, name, fixture=True)

        def leftmost_red(image):
            return min(
                (i // 3 % WIDTH for i in range(0, len(image), 3) if image[i:i + 3] == b"\xff\x00\x00"),
                default=None,
            )

        inside_x = leftmost_red(pixels["inside"])
        unmarked_x = leftmost_red(pixels["no-marker"])
        checks = {
            "reversed ordinals render 7, 6, 5": (
                pixels["reversed"] == pixels["expected-ordinals"]
                and pixels["reversed"] != pixels["ascending"]
            ),
            "gradient marker paints blue": any(
                pixels["gradient"][i:i + 3] == b"\x00\x00\xff"
                for i in range(0, len(pixels["gradient"]), 3)
            ),
            "inside marker reserves inline width": (
                inside_x is not None and unmarked_x is not None and inside_x > unmarked_x
            ),
        }
        (directory / "results.tsv").write_text(
            "".join(f"{'pass' if passed else 'fail'}\t{label}\n" for label, passed in checks.items()),
            encoding="utf-8",
        )
        return sum(checks.values()), len(checks)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wpt_root", type=Path)
    parser.add_argument("dump_binary", type=Path)
    parser.add_argument("output", type=Path, help="new output directory")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--wpt-revision", help="required for a WPT archive without Git metadata")
    args = parser.parse_args()
    if args.jobs < 1:
        parser.error("--jobs must be positive")
    root = args.wpt_root.resolve()
    binary = args.dump_binary.resolve()
    output = args.output.resolve()
    if not (root / SUITE).is_dir() or not (root / "fonts/Ahem.ttf").is_file():
        parser.error("WPT root must contain css/css-lists and fonts/Ahem.ttf")
    if not binary.is_file():
        parser.error("dump binary does not exist")
    wpt_revision = args.wpt_revision
    if wpt_revision is None:
        result = subprocess.run(["git", "-C", str(root), "rev-parse", "HEAD"],
                                capture_output=True, text=True)
        if result.returncode:
            parser.error("--wpt-revision is required for a WPT archive")
        wpt_revision = result.stdout.strip()

    repo = Path(__file__).resolve().parents[2]
    engine_revision = subprocess.check_output(["git", "-C", str(repo), "rev-parse", "HEAD"], text=True).strip()
    engine_changes = subprocess.check_output(
        ["git", "-C", str(repo), "status", "--porcelain", "--untracked-files=normal"], text=True
    )
    output.mkdir(parents=True, exist_ok=False)
    (output / "run.txt").write_text(
        f"engine checkout {engine_revision}\nWPT {wpt_revision}\nbinary {binary}\n"
        f"viewport {WIDTH}x{HEIGHT}\ncheckout changes at run time\n{engine_changes}",
        encoding="utf-8",
    )
    font_dir = output / "data/fonts"
    font_dir.mkdir(parents=True)
    shutil.copyfile(root / "fonts/Ahem.ttf", font_dir / "Ahem.ttf")

    documents = {
        path.relative_to(root).as_posix(): Metadata(path)
        for path in (root / SUITE).rglob("*")
        if path.suffix in DOCUMENT_SUFFIXES and path.is_file()
        and not {"support", "resources", "reference"} & set(path.relative_to(root / SUITE).parts[:-1])
    }
    reference_paths = set()
    for test, metadata in documents.items():
        for _, href in metadata.references:
            try:
                reference_paths.add(reference_path(test, href))
            except ValueError:
                continue  # reported with the comparison
    counts = Counter()
    resource_errors = []

    class Handler(SimpleHTTPRequestHandler):
        def log_request(self, code="-", size="-"):
            asset_log.write(f"{code}\t{self.path}\n")
            if isinstance(code, int) and code >= 400:
                resource_errors.append(self.path)

    with (output / "assets.tsv").open("w", buffering=1) as asset_log, \
            ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Handler, directory=root)) as server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            runner = Runner(root, binary, output, f"http://127.0.0.1:{server.server_port}/")

            def run(item):
                index, (test, metadata) = item
                kind = category(test, metadata, documents, reference_paths)
                result = runner.compare(index, test, metadata) if kind == "static-reftest" else ("skip", "", "")
                return (test, kind, *result)

            with (output / "results.tsv").open("w", newline="") as report, \
                    ThreadPoolExecutor(max_workers=args.jobs) as pool:
                writer = csv.writer(report, delimiter="\t")
                writer.writerow(["test", "category", "result", "artifacts", "details"])
                for row in pool.map(run, enumerate(sorted(documents.items()))):
                    writer.writerow(row)
                    counts[row[2] if row[2] != "skip" else row[1]] += 1
            controls_passed, controls_total = runner.check_fixtures()
        finally:
            server.shutdown()
            thread.join()

    for result, count in sorted(counts.items()):
        print(f"{result}: {count}")
    print(f"independent controls: {controls_passed}/{controls_total} pass")
    print(f"HTTP resource errors: {len(resource_errors)}")
    print(f"results: {output}")
    return int(bool(counts["error"] or resource_errors))


if __name__ == "__main__":
    raise SystemExit(main())
