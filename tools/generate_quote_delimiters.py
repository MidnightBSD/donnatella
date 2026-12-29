#!/usr/bin/env python3
"""Generate CSS quote data from matching cldr-misc-full and cldr-core archives."""

import argparse
import json
import tarfile


def generate(misc_path, core_path):
    fields = ("quotationStart", "quotationEnd", "alternateQuotationStart", "alternateQuotationEnd")
    with tarfile.open(misc_path) as misc:
        locales = {}
        for entry in misc:
            if entry.name.endswith("/delimiters.json"):
                main = json.load(misc.extractfile(entry))["main"]
                locale, data = next(iter(main.items()))
                locales[locale.lower()] = tuple(data["delimiters"][field] for field in fields)
        version = json.load(misc.extractfile("package/package.json"))["version"]

    with tarfile.open(core_path) as core:
        assert json.load(core.extractfile("package/package.json"))["version"] == version
        likely = json.load(core.extractfile("package/supplemental/likelySubtags.json"))
        aliases = json.load(core.extractfile("package/supplemental/aliases.json"))

    # Keep the existing Swiss and Liechtenstein German guillemet convention.
    for locale in ("de-ch", "de-li"):
        locales[locale] = ("«", "»", "‹", "›")

    likely = {key.lower(): value.lower() for key, value in likely["supplemental"]["likelySubtags"].items()}
    default = locales["en"]
    lookup = locales.copy()

    # Accept language-region tags for languages whose CLDR data names a script.
    for key, likely_tag in likely.items():
        language, script, region = likely_tag.split("-")
        if "-" not in key or not key.startswith(language + "-"):
            continue
        matches = (likely_tag, f"{language}-{script}", f"{language}-{region}", language)
        lookup.setdefault(key, next((locales[tag] for tag in matches if tag in locales), default))

    # Accept an explicit default script before a region, such as fr-Latn-CH.
    for key, marks in locales.items():
        parts = key.split("-")
        if len(parts) == 2 and (len(parts[1]) == 2 or parts[1].isdigit()):
            language, region = parts
            script = likely.get(key, likely.get(language, "")).split("-")[1:2]
            if script:
                lookup.setdefault(f"{language}-{script[0]}-{region}", marks)

    def resolve(tag):
        while tag:
            if tag in lookup:
                return lookup[tag]
            tag = tag.rpartition("-")[0]
        return default

    for tag, alias in aliases["supplemental"]["metadata"]["alias"]["languageAlias"].items():
        lookup.setdefault(tag.lower(), resolve(alias["_replacement"].lower()))

    print(f"// Generated from Unicode CLDR {version} by tools/generate_quote_delimiters.py.")
    print("// Copyright © 2004-2026 Unicode, Inc. See quote_delimiters.LICENSE.")
    print("pub(super) const QUOTE_DELIMITERS: &[(&str, [&str; 4])] = &[")
    for locale, marks in sorted(lookup.items()):
        if marks != resolve(locale.rpartition("-")[0]):
            row = ", ".join(json.dumps(mark, ensure_ascii=False) for mark in marks)
            print(f'    ("{locale}", [{row}]),')
    print("];")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cldr_misc_full")
    parser.add_argument("cldr_core")
    args = parser.parse_args()
    generate(args.cldr_misc_full, args.cldr_core)
