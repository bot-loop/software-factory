# tests/의 스크립트를 모두 돌린다
set -e
for t in tests/*.sh; do
  echo "$t"
  sh "$t"
done
