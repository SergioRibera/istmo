#!/usr/bin/env python3
"""Writes `src/cldr/data.rs`: the slice of CLDR istmo-i18n formats with.

Usage: tools/cldr.py <cldr-json checkout or download dir> <out.rs>

The input directory holds, per language, `<lang>/ca-gregorian.json`,
`<lang>/dateFields.json`, `<lang>/numbers.json`, `<lang>/units.json` and
`<lang>/listPatterns.json` (the `main/<lang>/` files of the cldr-json
`cldr-dates-full`, `cldr-numbers-full`, `cldr-units-full` and
`cldr-misc-full` packages), plus `weekData.json`, `timeData.json` and
`core-package.json` from `cldr-core`. `tools/fetch-cldr.sh` downloads
them. Run `cargo fmt -p istmo-i18n` afterwards.
"""

import json
import re
import sys
from pathlib import Path

# Regional variants after the base languages; `cldr.rs` picks them by region.
LANGUAGES = ["en", "es", "pt", "fr", "de", "it", "en-001", "pt-PT"]
# ISO order: Monday first.
DAYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
SKELETONS = {
    "hm24": "Hm",
    "hm12": "hm",
    "hms24": "Hms",
    "hms12": "hms",
    "month_day": "MMMd",
    "weekday_month_day": "MMMEd",
    "month_day_long": "MMMMd",
    "year_month": "yMMMM",
    "numeric_month_day": "Md",
}
UNITS = {
    "kilogram": "mass-kilogram",
    "pound": "mass-pound",
    "kilometer": "length-kilometer",
    "mile": "length-mile",
    "centimeter": "length-centimeter",
    "inch": "length-inch",
    "kilocalorie": "energy-kilocalorie",
    "kilojoule": "energy-kilojoule",
}
DURATIONS = {"hour": "duration-hour", "minute": "duration-minute", "second": "duration-second"}
PATTERN_LETTERS = set("yMLdEcHhmsa")


def rust_str(value):
    out = []
    for ch in value:
        if ch in '"\\':
            out.append("\\" + ch)
        elif ord(ch) < 0x20 or ord(ch) > 0x7E:
            out.append("\\u{%x}" % ord(ch))
        else:
            out.append(ch)
    return '"' + "".join(out) + '"'


def strs(values):
    return "[" + ", ".join(rust_str(v) for v in values) + "]"


def counts(table, prefix):
    pairs = []
    for key, value in table.items():
        if key.startswith(prefix):
            pairs.append((key[len(prefix):], value))
    order = ["zero", "one", "two", "few", "many", "other"]
    pairs.sort(key=lambda p: order.index(p[0]))
    assert pairs and pairs[-1][0] == "other", table
    return "&[" + ", ".join(f"({rust_str(k)}, {rust_str(v)})" for k, v in pairs) + "]"


def ident(lang):
    return lang.upper().replace("-", "_")


def check_pattern(lang, pattern):
    letters = set(c for c in re.sub(r"'[^']*'", "", pattern) if c.isascii() and c.isalpha())
    unknown = letters - PATTERN_LETTERS
    assert not unknown, f"{lang}: {pattern!r} uses {unknown}"
    return pattern


def load(root, lang, name):
    return json.loads((root / lang / f"{name}.json").read_text(encoding="utf-8"))["main"][lang]


def language(root, lang):
    greg = load(root, lang, "ca-gregorian")["dates"]["calendars"]["gregorian"]
    fields = load(root, lang, "dateFields")["dates"]["fields"]["day"]
    numbers = load(root, lang, "numbers")["numbers"]
    units = load(root, lang, "units")["units"]
    lists = load(root, lang, "listPatterns")["listPatterns"]
    symbols = numbers["symbols-numberSystem-latn"]
    months = greg["months"]
    days = greg["days"]
    avail = greg["dateTimeFormats"]["availableFormats"]
    month = lambda ctx, width: strs([months[ctx][width][str(i)] for i in range(1, 13)])
    day = lambda ctx, width: strs([days[ctx][width][d] for d in DAYS])
    relative = sorted(
        (int(k[len("relative-type-"):]), v) for k, v in fields.items() if k.startswith("relative-type-")
    )

    def list_pattern(kind):
        lp = lists[f"listPattern-type-{kind}"]
        return (
            f"ListPattern {{ two: {rust_str(lp['2'])}, start: {rust_str(lp['start'])}, "
            f"middle: {rust_str(lp['middle'])}, end: {rust_str(lp['end'])} }}"
        )

    out = [f"pub(crate) static {ident(lang)}: LocaleData = LocaleData {{"]
    out.append(f"    language: {rust_str(lang)},")
    out.append(f"    months_wide: {month('format', 'wide')},")
    out.append(f"    months_abbreviated: {month('format', 'abbreviated')},")
    out.append(f"    months_standalone_wide: {month('stand-alone', 'wide')},")
    out.append(f"    months_standalone_abbreviated: {month('stand-alone', 'abbreviated')},")
    out.append(f"    weekdays_wide: {day('format', 'wide')},")
    out.append(f"    weekdays_abbreviated: {day('format', 'abbreviated')},")
    out.append(f"    weekdays_standalone_wide: {day('stand-alone', 'wide')},")
    out.append(f"    weekdays_standalone_abbreviated: {day('stand-alone', 'abbreviated')},")
    out.append(f"    weekdays_standalone_short: {day('stand-alone', 'short')},")
    out.append(f"    weekdays_standalone_narrow: {day('stand-alone', 'narrow')},")
    periods = greg["dayPeriods"]["format"]["abbreviated"]
    out.append(f"    am: {rust_str(periods['am'])},")
    out.append(f"    pm: {rust_str(periods['pm'])},")
    for style in ["short", "medium", "long", "full"]:
        out.append(f"    date_{style}: {rust_str(check_pattern(lang, greg['dateFormats'][style]))},")
    for field, skeleton in SKELETONS.items():
        out.append(f"    {field}: {rust_str(check_pattern(lang, avail[skeleton]))},")
    out.append(
        "    relative_days: &[" + ", ".join(f"({k}, {rust_str(v)})" for k, v in relative) + "],"
    )
    out.append(
        f"    days_future: {counts(fields['relativeTime-type-future'], 'relativeTimePattern-count-')},"
    )
    out.append(
        f"    days_past: {counts(fields['relativeTime-type-past'], 'relativeTimePattern-count-')},"
    )
    out.append(f"    decimal: {rust_str(symbols['decimal'])},")
    out.append(f"    group: {rust_str(symbols['group'])},")
    out.append(f"    minus: {rust_str(symbols['minusSign'])},")
    out.append(f"    percent_sign: {rust_str(symbols['percentSign'])},")
    out.append(f"    minimum_grouping_digits: {int(numbers['minimumGroupingDigits'])},")
    out.append(
        f"    percent_pattern: {rust_str(numbers['percentFormats-numberSystem-latn']['standard'])},"
    )
    out.append("    units: Units {")
    for field, key in UNITS.items():
        out.append(f"        {field}: {counts(units['short'][key], 'unitPattern-count-')},")
    out.append("    },")
    for width in ["short", "narrow"]:
        out.append(f"    durations_{width}: Durations {{")
        for field, key in DURATIONS.items():
            out.append(f"        {field}: {counts(units[width][key], 'unitPattern-count-')},")
        out.append("    },")
    out.append(f"    unit_list_short: {list_pattern('unit-short')},")
    out.append(f"    unit_list_narrow: {list_pattern('unit-narrow')},")
    out.append("};")
    return "\n".join(out)


def regions(root):
    first_day = json.loads((root / "weekData.json").read_text())["supplemental"]["weekData"]["firstDay"]
    by_day = {}
    for region, day in first_day.items():
        if re.fullmatch(r"[A-Z]{2}", region) and day != "mon":
            by_day.setdefault(day, []).append(region)
    time = json.loads((root / "timeData.json").read_text())["supplemental"]["timeData"]
    h12 = sorted(r for r, v in time.items() if re.fullmatch(r"[A-Z]{2}|[0-9]{3}", r) and v["_preferred"] == "h")
    out = []
    for day in ["sun", "sat", "fri"]:
        out.append(
            f"pub(crate) const FIRST_DAY_{day.upper()}: &[&str] = &{strs(sorted(by_day.get(day, [])))};"
        )
    out.append(f"pub(crate) const HOUR_CYCLE_12: &[&str] = &{strs(h12)};")
    return "\n".join(out)


def main():
    root = Path(sys.argv[1])
    version = json.loads((root / "core-package.json").read_text())["version"]
    parts = [
        f"//! Generated by `tools/cldr.py` from CLDR {version} (cldr-json); do not edit.",
        "//! Unicode License v3: <https://www.unicode.org/license.txt>",
        "",
        "use super::{Durations, ListPattern, LocaleData, Units};",
        "",
        "/// CLDR release the tables come from.",
        f"pub(crate) const CLDR_VERSION: &str = {rust_str(version)};",
        "",
        "/// Every language with formatting data, the first being the fallback.",
        "pub(crate) static LANGUAGES: [&LocaleData; %d] = [%s];"
        % (len(LANGUAGES), ", ".join("&" + ident(l) for l in LANGUAGES)),
        "",
        regions(root),
        "",
    ]
    parts.extend(language(root, lang) + "\n" for lang in LANGUAGES)
    Path(sys.argv[2]).write_text("\n".join(parts), encoding="utf-8")


main()
