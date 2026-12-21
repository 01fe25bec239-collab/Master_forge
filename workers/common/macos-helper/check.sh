#!/bin/sh
# Build and smoke test in a fresh disposable directory from the workspace root.
set -eu
out=${1:?supply an absolute scratch directory}
case "$out" in /*) ;; *) exit 2;; esac
mkdir "$out"
here=$(dirname "$0")
plutil -lint "$here/rights.plist"
cargo build --offline --locked -p mf-worker --message-format=json >"$out/artifacts.jsonl"
lib=$(python3 - "$out/artifacts.jsonl" <<'PY'
import json,sys
for line in open(sys.argv[1]):
    item=json.loads(line)
    if item.get("target",{}).get("name")=="mf_worker":
        for file in item.get("filenames",[]):
            if file.endswith(".rlib"):
                print(file)
PY
)
rustc --edition=2024 "$here/main.rs" --extern mf_worker="$lib" -L "dependency=$(dirname "$lib")/deps" -o "$out/worker"
codesign --force --sign - --timestamp=none --entitlements "$here/rights.plist" "$out/worker"
codesign --verify --strict "$out/worker"
cd "$out"
env -i ./worker --check
