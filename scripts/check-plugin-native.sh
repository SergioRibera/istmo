#!/bin/sh
# Compile a plugin's `native/` backends against the Kotlin / Swift its
# contract generates (the plugin's own `tests/golden/*.expected`; Kotlin
# from the whole app files, `app_<prefix>_*.kt.expected`), with
# warnings as errors, on a plain JVM / any Swift toolchain: the runtime
# sources plus the stubs under `runtime/*/ci` stand in for the Android
# and Apple SDKs. Catches a backend that drifted from its contract
# without a device or an SDK. A plugin with feature directories
# (`native/features/<f>/{android,ios}/`) is checked with every feature on.
# The Swift side also carries every other
# plugin's generated Swift, as one app enabling them all would.
#
# usage: scripts/check-plugin-native.sh <plugin dir name> <kotlin package> <golden prefix> [<kotlin package> <golden prefix>]...
#   e.g. scripts/check-plugin-native.sh screen-capture dev.istmo.plugins.screencapture screen_capture
#   A crate with several contracts passes one package / prefix pair each.
#   KOTLINC / SWIFTC   compiler commands (default `kotlinc` / `swiftc`)
#   KOTLIN_CLASSPATH   at least kotlinx-coroutines-core-jvm
#   SKIP_KOTLIN / SKIP_SWIFT  set to skip one side
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
plugin_name=$1
plugin=$root/plugins/$1
shift
golden=$plugin/tests/golden
shared=$root/crates/media/tests/golden
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

if [ -z "${SKIP_KOTLIN:-}" ]; then
    runtime="$root/runtime/android/src/main/java/dev/istmo/runtime"
    ci="$root/runtime/android/ci"
    mkdir "$work/kt"
    # The files as an app receives them (`tests/golden/app_*`): package
    # line and the imports `istmo-build` writes, each shared type by name.
    while [ $# -ge 2 ]; do
        package=$1
        prefix=$2
        shift 2
        for part in types codecs host; do
            app="$golden/app_${prefix}_$part.kt.expected"
            if [ "$(head -n 1 "$app")" != "package $package" ]; then
                echo "$app is not in package $package" >&2
                exit 1
            fi
            cp "$app" "$work/kt/${prefix}_$part.kt"
        done
    done
    # The shared media types, generated once per app in their package.
    { echo "package dev.istmo.media"; echo; cat "$shared/istmo_media_types.kt.expected"; } \
        > "$work/kt/istmo_media_types.kt"
    # SDK surface a backend uses beyond the shared stubs: the plugin's own
    # `tests/kotlin-stubs`, compiled with it and never shipped.
    stubs=
    if [ -d "$plugin/tests/kotlin-stubs" ]; then
        stubs=$(find "$plugin/tests/kotlin-stubs" -name '*.kt' | sort)
    fi
    # `native/android/` and every feature's `native/features/<f>/android/`:
    # the check compiles the plugin with all its features on.
    kotlin_sources=$(find "$plugin/native" -path "*android/*.kt" | sort)
    echo "compiling $plugin_name native/android against its generated Kotlin"
    # shellcheck disable=SC2086 # KOTLINC may carry its own arguments.
    ${KOTLINC:-kotlinc} -Werror ${KOTLIN_CLASSPATH:+-classpath "$KOTLIN_CLASSPATH"} -d "$work/kt-out" \
        "$runtime/Bincode.kt" "$runtime/PluginHandler.kt" "$runtime/IstmoFrameSender.kt" \
        "$runtime/IstmoActivityBound.kt" "$ci"/*.kt $stubs \
        "$work/kt"/*.kt $kotlin_sources
fi

if [ -z "${SKIP_SWIFT:-}" ]; then
    swiftc=${SWIFTC:-swiftc}
    ci="$root/runtime/ios/ci"
    src="$root/runtime/ios/Sources/IstmoRuntime"
    ffi="$root/runtime/ios/Sources/IstmoFFI/include"
    module() {
        name=$1
        shift
        "$swiftc" -parse-as-library -emit-module -module-name "$name" \
            -I "$work" -I "$ffi" -emit-module-path "$work/$name.swiftmodule" "$@"
    }
    module Foundation "$ci/FoundationStub.swift" $(find "$ci" -name "FoundationStub+*.swift" | sort)
    # The Apple frameworks plugin natives import, in dependency order
    # (each stub imports only the ones before it). A framework's stub may
    # be split over `<Framework>Stub.swift` and `<Framework>Stub+<part>.swift`.
    for framework in CoreGraphics IOSurface CoreVideo CoreMedia QuartzCore AVFoundation \
        ReplayKit ScreenCaptureKit UIKit UserNotifications Intents Security Network NetworkExtension \
        CoreHaptics HealthKit AuthenticationServices AppIntents; do
        module "$framework" "$ci/${framework}Stub.swift" $(find "$ci" -name "${framework}Stub+*.swift" | sort)
    done
    # With CoreVideo, IOSurface and CoreMedia present, the runtime's Apple
    # sugar (`submit(_: CVPixelBuffer, meta:)`, ...) is part of it.
    module IstmoRuntime "$src/Bincode.swift" "$src/PluginException.swift" \
        "$src/PluginHandler.swift" "$src/IstmoRuntime.swift" "$src/IstmoFrameSender.swift" \
        "$src/IstmoFrameSender+Apple.swift"
    mkdir "$work/swift"
    # Every plugin with Swift goldens (this one included) shares the app
    # module, as in an app enabling them all: a backend naming another
    # plugin's type unqualified, or a namespace clash, fails here.
    for host in "$root"/plugins/*/tests/golden/*_host.swift.expected; do
        other=${host%_host.swift.expected}
        for part in types codecs host; do
            cp "${other}_$part.swift.expected" "$work/swift/$(basename "$other")_$part.swift"
        done
    done
    cp "$shared/istmo_media_types.swift.expected" "$work/swift/istmo_media_types.swift"
    echo "type-checking $plugin_name native/ios against the generated Swift of every plugin"
    "$swiftc" -typecheck -warnings-as-errors -I "$work" -I "$ffi" -module-name App \
        "$work/swift"/*.swift $(find "$golden" -name "AppActionIntents.swift" 2>/dev/null) \
        $(find "$plugin/native" -path "*ios/*.swift" | sort)
fi
echo "$plugin_name native backends compile against the generated code"
