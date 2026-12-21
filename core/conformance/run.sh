#!/usr/bin/env bash
# Runs every conformance case on the Go, Rust, Python and Java live engines,
# on the .NET and Python SDKs on the core, and on octopus-core directly, and
# writes results/report.md. Pass --strict to exit non-zero on any failure, on
# any engine (Java too, since it conforms from 2026-12-13). MVN picks the
# Maven to build the Java SDK with (default: mvn). The Python SDK's run on the
# core (python-core) needs octopus_core built from this checkout in PYTHON
# (cd core/bindings/python && maturin develop).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
results="$here/results"
mkdir -p "$results"
python="${PYTHON:-$(command -v "$here/../../../.venv/bin/python" || command -v python3)}"

(cd "$here/runners/go" && go run . "$here/cases") > "$results/go.json" 2> "$results/go.stderr"
(cd "$here/runners/rust" && cargo run --quiet --release -- "$here/cases") > "$results/rust.json" 2> "$results/rust.stderr"
(cd "$here/runners/core" && cargo run --quiet --release -- "$here/cases") > "$results/core.json" 2> "$results/core.stderr"
"$python" "$here/runners/python/run.py" "$here/cases" > "$results/python.json" 2> "$results/python.stderr"
"$python" "$here/runners/python/run.py" "$here/cases" --engine core > "$results/python-core.json" 2> "$results/python-core.stderr"

# The .NET SDK loads the core's C ABI from core/target.
(cd "$here/.." && cargo build --quiet -p octopus-live-ffi) 2> "$results/dotnet-build.stderr"
(cd "$here/runners/dotnet" && dotnet build -c Release -nologo -v quiet) > "$results/dotnet-build.log" 2>> "$results/dotnet-build.stderr"
(cd "$here/runners/dotnet" && dotnet run -c Release --no-build -- "$here/cases") > "$results/dotnet-core.json" 2> "$results/dotnet-core.stderr"

# The Java SDK, built from this checkout; the runner compiles against it.
java_sdk="$here/../../java"
java_out="$results/java-classes"
(cd "$java_sdk" && "${MVN:-mvn}" -B -q -DskipTests compile dependency:build-classpath -Dmdep.outputFile=target/conformance-classpath.txt) \
  > "$results/java-build.log" 2> "$results/java-build.stderr"
java_cp="$java_sdk/target/classes:$(cat "$java_sdk/target/conformance-classpath.txt")"
rm -rf "$java_out" && mkdir -p "$java_out"
javac -d "$java_out" -cp "$java_cp" "$here/runners/java/Runner.java" >> "$results/java-build.log" 2>> "$results/java-build.stderr"
java -cp "$java_out:$java_cp" Runner "$here/cases" > "$results/java.json" 2> "$results/java.stderr"

python3 "$here/check.py" "$results/go.json" "$results/rust.json" "$results/python.json" "$results/python-core.json" "$results/dotnet-core.json" "$results/java.json" "$results/core.json" \
  --report "$results/report.md" "$@"
