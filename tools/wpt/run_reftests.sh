#!/bin/sh
# run_reftests.sh WPT_ROOT DUMP_BIN OUT_DIR WIDTH [--run-scripts] [DIR...]
#
# Runs Web Platform Tests reftest pairs (HTML files with <link rel="match">)
# through donnatella-dump --render and pixel-compares test vs reference with
# ImageMagick `compare -metric AE` (fuzz 5%). Files using testharness.js or
# rel="mismatch" are skipped (they are not visual reftests).
#
# Output: $OUT_DIR/results.tsv (dir, test, ref, ae, pass) and
#         $OUT_DIR/failures.txt, plus a per-directory summary on stdout.
#
# WPT layout assumes an ~800px wide viewport, so pass WIDTH=800.
# --run-scripts enables scripts on both sides and maps /common/ support files.

set -u

WPT=$(cd "$1" && pwd) || exit 1
DUMP=$2
# map absolute /fonts/ and /resources/ URLs into the local WPT checkout so
# file:// rendering can load Ahem etc. (test and ref get the same mapping);
# both the bare path form (page loaded from a file path) and the file:/// URL
# form (resolved against a file:// base) are covered
DONNATELLA_URL_MAP="/fonts/=file://$WPT/fonts/;/resources/=file://$WPT/resources/;file:///fonts/=file://$WPT/fonts/;file:///resources/=file://$WPT/resources/"
OUT=$3
WIDTH=$4
shift 4
run_scripts=
if [ "${1-}" = --run-scripts ]; then
    run_scripts=1
    shift
    DONNATELLA_URL_MAP="$DONNATELLA_URL_MAP;/common/=file://$WPT/common/;file:///common/=file://$WPT/common/"
fi
export DONNATELLA_URL_MAP
if [ $# -eq 0 ]; then
    set -- css/CSS2
fi

mkdir -p "$OUT"
RESULTS="$OUT/results.tsv"
FAILS="$OUT/failures.txt"
: > "$RESULTS"
: > "$FAILS"

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

reference_links() {
    grep -Ei "<link[[:space:]]+([^>]*[[:space:]])?rel[[:space:]]*=[[:space:]]*(\"$2\"|'$2'|$2([[:space:]>/]|$))" "$1"
}

match_href() {
    reference_links "$1" match |
        sed -nE -e 's/.*[[:space:]]href[[:space:]]*=[[:space:]]*"([^"]+)".*/\1/p' \
                -e "s/.*[[:space:]]href[[:space:]]*=[[:space:]]*'([^']+)'.*/\1/p" \
                -e "s/.*[[:space:]]href[[:space:]]*=[[:space:]]*([^[:space:]\"'>]+).*/\1/p" |
        head -1
}

render_case() {
    if [ -n "$run_scripts" ]; then
        set -- "$@" --run-scripts --url "file://$2"
    fi
    output=$1
    input=$2
    shift 2
    "$DUMP" "$@" --render "$output" --width "$WIDTH" "$input" >/dev/null 2>&1
}

grand_total=0
grand_pass=0

for d in "$@"; do
    total=0
    pass=0
    [ -d "$WPT/$d" ] || { echo "SKIP $d (not present)"; continue; }
    for f in $(find "$WPT/$d" -name '*.html' -o -name '*.xhtml' | sort); do
        case "$f" in *-ref.html|*-ref.xhtml|*/support/*|*/resources/*) continue;; esac
        grep -q 'testharness' "$f" && continue
        reference_links "$f" mismatch >/dev/null && continue
        href=$(match_href "$f")
        [ -n "$href" ] || continue
        case "$href" in
            //*) continue;;
            /*) ref="$WPT$href";;
            *) ref="$(dirname "$f")/$href";;
        esac
        [ -f "$ref" ] || continue
        total=$((total + 1))

        a="$WORK/a.png"; b="$WORK/b.png"
        if ! render_case "$a" "$f" || ! render_case "$b" "$ref" \
            || [ ! -s "$a" ] || [ ! -s "$b" ]; then
            echo "$d|$f|render-failed|0" >> "$RESULTS"
            echo "$f (render failed)" >> "$FAILS"
            continue
        fi
        ha=$(identify -format '%h' "$a"); hb=$(identify -format '%h' "$b")
        wa=$(identify -format '%w' "$a"); wb=$(identify -format '%w' "$b")
        h=$ha; [ "$hb" -gt "$h" ] && h=$hb
        w=$wa; [ "$wb" -gt "$w" ] && w=$wb
        # force RGB (png:color-type=2) on both: ImageMagick otherwise writes
        # grayscale PNGs for gray content and `compare` then silently returns
        # AE=0 for cross-colorspace pairs (false pass)
        convert "$a" -background white -alpha remove -gravity northwest -extent "${w}x${h}" -define png:color-type=2 "$WORK/an.png" 2>/dev/null
        convert "$b" -background white -alpha remove -gravity northwest -extent "${w}x${h}" -define png:color-type=2 "$WORK/bn.png" 2>/dev/null
        ae=$(compare -metric AE -fuzz 5% "$WORK/an.png" "$WORK/bn.png" null: 2>&1)
        # ImageMagick 7 appends a normalized value ("4 (4e-06)") and may write
        # large counts in exponent form; keep the count as a plain integer
        ae=${ae%% *}
        case "$ae" in
            (*[!0-9.e+]*|"") ae=999999999;;
            (*) ae=$(printf '%.0f' "$ae");;
        esac
        # pass threshold: 0.2% of pixels, minimum 50
        thresh=$(( w * h / 500 ))
        [ "$thresh" -lt 50 ] && thresh=50
        ok=0
        if [ "$(echo "$ae <= $thresh" | bc 2>/dev/null || echo 1)" = "1" ]; then
            ok=1
            pass=$((pass + 1))
        else
            echo "$f ae=$ae (thresh $thresh)" >> "$FAILS"
        fi
        echo "$d|$f|$ref|$ae|$ok" >> "$RESULTS"
    done
    grand_total=$((grand_total + total))
    grand_pass=$((grand_pass + pass))
    if [ "$total" -gt 0 ]; then
        pct=$(( pass * 100 / total ))
        echo "$d: $pass/$total pass (${pct}%)"
    else
        echo "$d: no reftest pairs found"
    fi
done

echo "TOTAL: $grand_pass/$grand_total pass"
if [ "$grand_total" -gt 0 ]; then
    echo "TOTAL: $(( grand_pass * 100 / grand_total ))% pass"
fi
echo "results: $RESULTS  failures: $FAILS"
