#!/bin/sh
# Compile the Kotlin that `istmo-build` generates into apps (the golden
# fixtures under `crates/build/tests/golden`) with warnings as errors, on
# a plain JVM: the runtime's JVM-only sources (`Bincode`, `PluginHandler`)
# plus the stubs in this directory stand in for the Android SDK.
#
# usage: runtime/android/ci/compile-goldens.sh
#   KOTLINC           compiler command (default `kotlinc`)
#   KOTLIN            runner command (default `kotlin`)
#   KOTLIN_CLASSPATH  extra classpath, at least kotlinx-coroutines-core-jvm
set -eu

root=$(cd "$(dirname "$0")/../../.." && pwd)
ci="$root/runtime/android/ci"
runtime="$root/runtime/android/src/main/java/dev/istmo/runtime"
golden="$root/crates/build/tests/golden"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

compile() {
    label=$1
    shift
    echo "compiling $label"
    # shellcheck disable=SC2086 # KOTLINC may carry its own arguments.
    ${KOTLINC:-kotlinc} -Werror ${KOTLIN_CLASSPATH:+-classpath "$KOTLIN_CLASSPATH"} \
        -d "$work/out-$label" \
        "$runtime/Bincode.kt" "$runtime/PluginHandler.kt" "$runtime/IstmoFrameSender.kt" "$ci"/*.kt "$@"
}

# Generated files carry no `package` line: the app build prepends it.
stage() {
    dir=$1
    name=$2
    mkdir -p "$dir"
    { echo "package dev.istmo.runtime"; echo; cat "$golden/$name.kt.expected"; } > "$dir/$name.kt"
}

# Contracts whose types, codecs and both roles all have goldens.
for contract in coverage live_activity permissions; do
    host="$work/$contract-host"
    for part in types codecs host; do
        stage "$host" "${contract}_$part"
    done
    compile "$contract-host" "$host"/*.kt
    [ -f "$golden/${contract}_client.kt.expected" ] || continue
    client="$work/$contract-client"
    # The `<T>Codecs` interface: its own file in a client-only app, else
    # the dispatcher file declares it.
    interface=codecs_interface
    [ -f "$golden/${contract}_$interface.kt.expected" ] || interface=host
    for part in types codecs "$interface" client; do
        stage "$client" "${contract}_$part"
    done
    compile "$contract-client" "$client"/*.kt
done

# Rust's bytes for the coverage values (unknown variants of its
# `#[non_exhaustive]` enums included) decode and write back unchanged.
mkdir "$work/coverage-wire"
for part in types codecs host; do
    stage "$work/coverage-wire" "coverage_$part"
done
compile coverage-wire "$work/coverage-wire"/*.kt "$ci/wire/CoverageWire.kt"
${KOTLIN:-kotlin} -classpath "$work/out-coverage-wire${KOTLIN_CLASSPATH:+:$KOTLIN_CLASSPATH}" \
    dev.istmo.runtime.CoverageWireKt "$golden/coverage_wire.hex.expected"

# What an app outside `dev.istmo.runtime` receives: package line and
# runtime imports included, one contract in its plugin's own package.
mkdir "$work/packaged"
for name in "$golden"/packaged_*.kt.expected; do
    base=$(basename "$name" .kt.expected)
    cp "$name" "$work/packaged/$base.kt"
done
compile packaged "$work/packaged"/*.kt

# First-party contracts (`crates/plugins/tests/golden`), as the
# `android-multi` example generates them into `dev.istmo.multi.gen`, with
# its `istmo.service_control` backend and the SDK stubs it needs.
plugins_golden="$root/crates/plugins/tests/golden"
multi="$root/examples/android-multi"
mkdir "$work/service-control"
for part in types codecs host; do
    {
        echo "package dev.istmo.multi.gen"
        echo
        # Only the runtime types the file names: an unused import warns.
        for import in BackendException Bincode HandleReleaser IstmoBytesOut IstmoFrameSender \
            IstmoGeneratedApi IstmoRuntime NativeHandleId PluginException PluginHandler PluginResult; do
            if grep -v '^ *//' "$plugins_golden/service_control_$part.kt.expected" | grep -qw "$import"; then
                echo "import dev.istmo.runtime.$import"
            fi
        done
        echo
        cat "$plugins_golden/service_control_$part.kt.expected"
    } > "$work/service-control/service_control_$part.kt"
done
compile service-control "$work/service-control"/*.kt "$multi"/tests/kotlin-stubs/*.kt \
    "$multi/android/app/src/main/java/dev/istmo/multi/ServiceControlBackendImpl.kt"

# Services and workers declare their own package.
mkdir "$work/background"
for name in service_foreground worker_backup; do
    cp "$golden/$name.kt.expected" "$work/background/$name.kt"
done
compile background "$work/background"/*.kt
echo "generated Kotlin compiles without warnings"
