#!/usr/bin/env bash
# Download the cldr-json files `tools/cldr.py` reads into <dir>, then
# regenerate `src/cldr/data.rs` from them.
#
#   crates/i18n/tools/fetch-cldr.sh /tmp/cldr [git ref, default main]
set -euo pipefail

dir=${1:?usage: fetch-cldr.sh <empty dir> [ref]}
ref=${2:-main}
base="https://raw.githubusercontent.com/unicode-org/cldr-json/$ref/cldr-json"
crate=$(cd "$(dirname "$0")/.." && pwd)

mkdir -p "$dir"
for lang in en es pt fr de it en-001 pt-PT; do
    mkdir -p "$dir/$lang"
    curl -sfL "$base/cldr-dates-full/main/$lang/ca-gregorian.json" -o "$dir/$lang/ca-gregorian.json"
    curl -sfL "$base/cldr-dates-full/main/$lang/dateFields.json" -o "$dir/$lang/dateFields.json"
    curl -sfL "$base/cldr-numbers-full/main/$lang/numbers.json" -o "$dir/$lang/numbers.json"
    curl -sfL "$base/cldr-units-full/main/$lang/units.json" -o "$dir/$lang/units.json"
    curl -sfL "$base/cldr-misc-full/main/$lang/listPatterns.json" -o "$dir/$lang/listPatterns.json"
done
curl -sfL "$base/cldr-core/supplemental/weekData.json" -o "$dir/weekData.json"
curl -sfL "$base/cldr-core/supplemental/timeData.json" -o "$dir/timeData.json"
curl -sfL "$base/cldr-core/package.json" -o "$dir/core-package.json"

python3 -I "$crate/tools/cldr.py" "$dir" "$crate/src/cldr/data.rs"
rustfmt --edition 2024 "$crate/src/cldr/data.rs"
