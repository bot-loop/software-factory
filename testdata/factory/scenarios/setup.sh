#!/bin/sh
# 명령 대조의 폴더를 만든다: 원격 하나씩을 쓰는 프로젝트 둘(p/a, p/b)과 셸 스크립트 에이전트.
# 커밋 시각과 작성자가 정해져 있어 같은 경로에서는 늘 같은 것이 나온다.
# 쓰는 법: setup.sh <빈 폴더의 절대 경로>
set -eu
from=$(cd "$(dirname "$0")" && pwd)
dir=$1
export GIT_AUTHOR_DATE='2026-01-02T03:04:05Z' GIT_COMMITTER_DATE='2026-01-02T03:04:05Z'

mkdir "$dir/home"
cp "$from/checks.yaml" "$dir/checks.yaml"
for name in a b; do
  at=$dir/p/$name
  mkdir -p "$at/source" "$at/tasks"
  cd "$at/source"
  git init -q -b main
  printf 'verify:\n  - test -f hello.txt\n  - grep -q ok hello.txt\nprotected_paths: [deploy/]\n' > .factory.yaml
  mkdir deploy
  echo 처음 > app.txt
  echo 그대로 > deploy/run.sh
  git add -A
  git commit -q -m init
  git clone -q --bare . "$at/remote.git"
  git remote add origin "$at/remote.git"

  # 받은 지시를 모두 남기고, act.sh가 있으면 그것을, 없으면 정해진 파일을 쓴다. 현재 폴더는 작업 폴더다
  cat > "$at/agent.sh" <<AGENT
#!/bin/sh
[ "\$1" = --version ] && { echo fake 1.0; exit 0; }
cat >> $at/prompts.log
if [ -f $at/act.sh ]; then . $at/act.sh; else echo ok > hello.txt; echo 완료; fi
AGENT
  chmod 755 "$at/agent.sh"
  # 올린 횟수를 센다
  printf '#!/bin/sh\ncat >/dev/null\necho push >> %s/pushes.log\n' "$at" > "$at/remote.git/hooks/post-receive"
  chmod 755 "$at/remote.git/hooks/post-receive"

  cat > "$at/factory.yaml" <<CONFIG
repo: {url: $at/remote.git, base: main}
tracker: {kind: localmd}
publisher: {kind: local}
notifier: {kind: log}
sandbox: {kind: host}
agent: {command: [$at/agent.sh]}
memory: {dir: memory}
CONFIG
done

# 일감을 만든다: task.sh <프로젝트> <일감 ID> <제목> <우선순위(high, medium, low)>
cat > "$dir/task.sh" <<'TASK'
printf -- '---\ntitle: %s\nstatus: ready\npriority: %s\n---\n설명\n\n## 완료 조건\n\n- hello.txt 파일이 있다\n' "$3" "$4" > "p/$1/tasks/$2.md"
TASK
# 대상 레포의 base에 커밋을 더한다: commit.sh <프로젝트> (고친 것은 p/<프로젝트>/source에 둔다)
cat > "$dir/commit.sh" <<'COMMIT'
export GIT_AUTHOR_DATE='2026-01-03T03:04:05Z' GIT_COMMITTER_DATE='2026-01-03T03:04:05Z'
cd "p/$1/source" && git add -A && git commit -q -m next && git push -q origin main && rm -f ../pushes.log
COMMIT
