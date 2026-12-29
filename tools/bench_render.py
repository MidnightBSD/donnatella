#!/usr/bin/env python3
"""Compare Donnatella headless render performance on repeatable local pages."""

import argparse
import json
import mmap
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


def write_fixtures(directory):
    common = """<!doctype html><meta charset=utf-8><style>
        body { font-family: sans-serif; font-size: 14px }
        h2, p { margin: 12px 0 }
        table { border-collapse: collapse; width: 95% }
        td, th { border: 1px solid #bbb; padding: 3px }
        td:first-child { width: 14% }
        .card { margin: 8px; padding: 6px; border: 1px solid #ccc }
        .cards { display: grid; grid-template-columns: repeat(3, 1fr); gap: 4px }
        .row { display: flex; width: fit-content; gap: 8px }
        .anchor { position: relative; padding: 2px 8px; border: 1px solid #ccc }
        .badge { position: absolute; width: 32px; height: 12px; background: #dde }
        .end { right: 8px; top: 3px }
        </style>"""
    table_rows = ''.join(
        '<tr>' + ''.join(f'<td>Row {row}, column {col}</td>' for col in range(8)) + '</tr>'
        for row in range(20)
    )
    table = '<table><thead><tr><th colspan=8>Measurements</th></tr></thead><tbody>' + table_rows + '</tbody></table>'
    cards = ''.join(
        f'<section class=card><h2>Section {index}</h2><p>Read the notes before selecting a result.</p>'
        '<div class=row><b>Details</b><span>Related item</span></div>'
        '<ul><li>First point<li>Second point</ul></section>'
        for index in range(24)
    )
    positioned = ''.join(
        f'<section class=anchor><p>Source row {index}</p><div class=badge></div>'
        '<div class="badge end"></div><p>Following block</p></section>'
        for index in range(500)
    )
    ruby_style = """<style>
        .ruby { writing-mode: vertical-rl; font: 16px/1.2 sans-serif }
        .ruby rt { font-size: 10px }
        </style>"""
    ruby = '<div class=ruby>' + ' '.join(
        '<ruby><span>漢字</span><rt>かな</rt></ruby>' for _ in range(24)
    ) + '</div>'
    workloads = {
        'tables': (table + '<p>Notes about this table.</p>') * 12,
        'mixed': ('<main class=cards>' + cards + '</main>' + table) * 5,
        'positioned': positioned,
        'vertical-ruby': ruby_style + ruby,
    }
    for name, html in workloads.items():
        (directory / f'{name}.html').write_text(common + html, encoding='utf-8')
    return workloads.keys()


def measure(binary, directory, workload):
    command = [str(binary), '--width', '900', '--height', '768', '--render',
               str(directory / 'frame.png'), str(directory / f'{workload}.html')]
    start = time.perf_counter()
    with (directory / 'render.log').open('wb') as log:
        with subprocess.Popen(command, stdout=log, stderr=log) as process:
            _, status, usage = os.wait4(process.pid, 0)
            process.returncode = os.waitstatus_to_exitcode(status)
    elapsed = time.perf_counter() - start
    if process.returncode:
        message = (directory / 'render.log').read_text(errors='replace')
        raise RuntimeError(f'{binary} failed on {workload}\n{message}')
    return {'wall_s': elapsed, 'cpu_s': usage.ru_utime + usage.ru_stime, 'peak_rss_kib': usage.ru_maxrss}


def warm_executable(binary):
    # On BSD, a binary's cached file pages may be mapped into a new process
    # at exec. Warm the same pages for old and newly linked executables so the
    # kernel's executable residency does not dominate the RSS comparison.
    page_size = os.sysconf('SC_PAGE_SIZE')
    with binary.open('rb') as executable, mmap.mmap(executable.fileno(), 0, access=mmap.ACCESS_READ) as mapping:
        for offset in range(0, len(mapping), page_size):
            _ = mapping[offset]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('builds', nargs='+', metavar='LABEL=PATH', help='headless binaries, baseline first')
    parser.add_argument('--runs', type=int, default=7, help='measured runs per build and workload')
    parser.add_argument('--output', type=Path, help='write measurements and medians as JSON')
    args = parser.parse_args()
    if args.runs < 1:
        parser.error('--runs must be positive')

    builds = {}
    for entry in args.builds:
        label, separator, path = entry.partition('=')
        binary = Path(path).resolve()
        if not separator or not label or label in builds or not binary.is_file() or not os.access(binary, os.X_OK):
            parser.error(f'expected a unique label and executable path, got {entry!r}')
        builds[label] = binary

    results = {}
    print(f"{'Workload':<14} {'Build':<12} {'CPU (s)':>9} {'Wall (s)':>9} {'RSS (MiB)':>10}", flush=True)
    with tempfile.TemporaryDirectory(prefix='donnatella-bench-') as directory:
        directory = Path(directory)
        for workload in write_fixtures(directory):
            samples = {label: [] for label in builds}
            for binary in builds.values():
                warm_executable(binary)
                measure(binary, directory, workload)
            # Rotate the order so warming and machine load affect builds evenly.
            ordered = list(builds.items())
            for run in range(args.runs):
                offset = run % len(ordered)
                for label, binary in ordered[offset:] + ordered[:offset]:
                    samples[label].append(measure(binary, directory, workload))

            summary = {}
            for label, runs in samples.items():
                median = {key: statistics.median(run[key] for run in runs) for key in runs[0]}
                summary[label] = {'median': median, 'samples': runs}
                print(f"{workload:<14} {label:<12} {median['cpu_s']:9.3f} "
                      f"{median['wall_s']:9.3f} {median['peak_rss_kib'] / 1024:10.1f}", flush=True)
            results[workload] = summary

    if args.output:
        args.output.write_text(json.dumps(results, indent=2) + '\n', encoding='utf-8')


if __name__ == '__main__':
    main()
