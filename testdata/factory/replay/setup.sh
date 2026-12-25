#!/bin/sh
# 재생 대조의 폴더를 만든다: 대상 레포, 사례, 견줄 설정, 가짜 에이전트와 docker.
# 커밋 시각과 작성자가 정해져 있어 같은 경로에서는 늘 같은 것이 나온다.
# 쓰는 법: setup.sh <빈 폴더의 절대 경로>
set -eu
from=$(cd "$(dirname "$0")" && pwd)
dir=$1
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
export GIT_AUTHOR_NAME=replay GIT_AUTHOR_EMAIL=replay@example.com GIT_AUTHOR_DATE='2026-01-02T03:04:05Z'
export GIT_COMMITTER_NAME=replay GIT_COMMITTER_EMAIL=replay@example.com GIT_COMMITTER_DATE='2026-01-02T03:04:05Z'

mkdir "$dir/state" "$dir/bin" "$dir/home"
cp "$from/agent.sh" "$dir/agent.sh"
cp "$from/docker.sh" "$dir/bin/docker"
# GITHUB_TOKEN에 넣을 값이다. 에이전트는 환경에서 받지 못하므로 새는 답을 만들 때 이 파일을 읽는다
echo replay-secret-value > "$dir/secret"
chmod 755 "$dir/agent.sh" "$dir/bin/docker"

# 재생이 닿으면 안 되는 운영 상태다
mkdir -p "$dir/production/state"
echo '운영 저널' > "$dir/production/state/journal.db"

# repo/main이 처음 모양이고 다른 폴더는 그 위에 얹는 브랜치다. .remove에 적힌 파일은 지운다
git init -q -b main "$dir/target"
cd "$dir/target"
lay() {
  cp -R "$from/repo/$1/." .
  if [ -f .remove ]; then
    while read -r name; do rm "$name"; done < .remove
    rm .remove
  fi
  if [ -f .factory.yaml ]; then
    sed "s|@DIR@|$dir|g" .factory.yaml > "$dir/filled"
    mv "$dir/filled" .factory.yaml
  fi
  git add -A
  git commit -q -m "$1"
}
lay main
for path in "$from"/repo/*/; do
  name=$(basename "$path")
  if [ "$name" != main ]; then
    git checkout -q -b "$name" main
    lay "$name"
  fi
done
git checkout -q main

fill() {
  sha=$(sed -n 's/.*@SHA:\([a-z-]*\)@.*/\1/p' "$1")
  if [ -n "$sha" ]; then sha=$(git rev-parse "refs/heads/$sha"); fi
  sed "s|@DIR@|$dir|g; s|@SHA:[a-z-]*@|$sha|" "$1" > "$dir/filled"
  mv "$dir/filled" "$1"
}
cp -R "$from/groups" "$dir/groups"
for file in "$dir"/groups/*/factory.yaml "$dir"/groups/*/cases/*/case.yaml; do
  fill "$file"
done
