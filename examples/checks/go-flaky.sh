#!/bin/sh
# 테스트를 순서를 섞어 여러 번 돌려 한 번이라도 지면 진 테스트와 패키지를 내고 1로 끝난다.
#   sh examples/checks/go-flaky.sh 5
# 섞는 씨앗은 출력에서 빼 같은 실패가 같은 결과가 되게 함.
set -eu
usage() { echo "쓰는 법: go-flaky.sh <횟수 2..50>" >&2; exit 2; }
count="${1:-}"
case "$count" in '' | *[!0-9]*) usage ;; esac
[ "$count" -ge 2 ] && [ "$count" -le 50 ] || usage

out="$(go test -count="$count" -shuffle=on ./... 2>&1)" && exit 0
# 컴파일 실패는 패키지 줄만으로는 까닭이 안 보여, 진 테스트 이름이 없으면 출력 끝을 낸다
if printf '%s\n' "$out" | grep -q '^ *--- FAIL:'; then
  printf '%s\n' "$out" | awk '
    /^ *--- FAIL:/ { print "--- FAIL: " $3 }
    /^FAIL[ \t]/ { print "FAIL\t" $2 }' | LC_ALL=C sort -u
else
  printf '%s\n' "$out" | grep -v '^-test\.shuffle ' | tail -n 40
fi
exit 1
