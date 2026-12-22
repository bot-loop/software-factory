#!/bin/sh
# main과 테스트에서 닿지 않는 함수가 있으면 내고 1로 끝난다. deadcode는 찾아도 0으로 끝나서 출력으로 가른다.
# 도구 판은 옆의 tools.mod에 고정함.
#   sh examples/checks/go-deadcode.sh
set -eu
out="$(go tool -modfile="$(dirname "$0")/tools.mod" deadcode -test ./...)"
[ -z "$out" ] || { printf '%s\n' "$out"; exit 1; }
