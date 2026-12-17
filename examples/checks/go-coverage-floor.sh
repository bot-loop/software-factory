#!/bin/sh
# 패키지마다 문장 커버리지를 재서 기준(%) 아래인 패키지를 내고 1로 끝난다. 테스트가 실패해도 1이다.
# .factory.yaml의 checks에 넣으면 scout가 실패를 "테스트 보강" 일감으로 만든다.
#   sh examples/checks/go-coverage-floor.sh 60
set -eu
floor="${1:?쓰는 법: go-coverage-floor.sh <기준 퍼센트>}"
out="$(go test -cover ./... 2>&1)" || { printf '%s\n' "$out" | tail -n 40; exit 1; }
printf '%s\n' "$out" | awk -v floor="$floor" '
  $1 == "ok" {
    for (i = 3; i <= NF; i++) if ($i == "coverage:") {
      pct = $(i + 1); sub(/%/, "", pct)
      if (pct + 0 < floor + 0) { printf "%s %s%% (기준 %s%%)\n", $2, pct, floor; low = 1 }
    }
  }
  END { exit low }'
