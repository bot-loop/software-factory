#!/bin/sh
# PATH 앞에 두는 가짜 docker다. 받은 인자를 state/docker.log에 적고, `run --rm`이면 명령을 이 컴퓨터에서 돌린다.
state=$(cd "$(dirname "$0")/../state" && pwd)
{ printf '%s\037' "$@"; printf '\n'; } >> "$state/docker.log"
if [ "$1 $2" != "run --rm" ]; then exit 0; fi

# 컨테이너는 -e로 넘긴 이름의 값만 본다
secret=${REPLAY_SECRET:-}
unset GITHUB_TOKEN REPLAY_SECRET
work= home=
shift
while [ $# -gt 0 ]; do
  case "$1" in
    --rm | -i) shift ;;
    -v)
      case "$2" in
        *:/work) work=${2%:/work} ;;
        *) home=${2%:*} ;;
      esac
      shift 2 ;;
    -e)
      case "$2" in
        HOME=*) ;;
        REPLAY_SECRET) export REPLAY_SECRET="$secret" ;;
        *=*) export "$2" ;;
      esac
      shift 2 ;;
    -*) shift 2 ;;
    *) break ;;
  esac
done
shift # 이미지
export HOME="$home"
cd "$work" || exit 125
exec "$@"
