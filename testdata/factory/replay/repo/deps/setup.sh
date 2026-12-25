# deps.txt의 이름을 받아 deps.lock을 다시 쓴다
if grep -q missing deps.txt; then
  echo "missing을 찾지 못함"
  exit 1
fi
printf '잠금: %s\n' $(cat deps.txt) > deps.lock
