#!/bin/sh
# cron, systemd 타이머, launchd가 factory를 부를 때 쓰는 스크립트. 이 폴더를 ~/factory-projects로 복사했다고 본다.
#   sh poll.sh                     poll (로그는 poll.log)
#   sh poll.sh scout               scout (로그는 scout-cron.log)
#   sh poll.sh digest -since 7d    한 주 요약 (로그는 digest-cron.log)
#   sh poll.sh doctor              터미널에서 손으로 돌리면 로그 파일 대신 화면에 낸다
# 토큰 값은 이 스크립트와 crontab, 타이머, plist에 적지 않는다. 저장소 밖의 권한 600 파일에 둔다.
#   mkdir -p ~/.config/factory && (umask 077 && cat > ~/.config/factory/claude-oauth-token)   # 붙여 넣고 Ctrl-D
#   (umask 077 && cat > ~/.config/factory/github-token)                                       # GitHub 개인 토큰
#   (umask 077 && cat > ~/.config/factory/digest-webhook)                                     # digest.yaml이 웹훅일 때
# claude-oauth-token이 없으면 이 컴퓨터에 로그인된 claude를 쓴다. 로그인을 못 읽으면 poll이 claude auth status에서 멈추고 로그에 남긴다.
# claude 명령에 --bare를 붙이면 토큰을 읽지 않는다.
# github-token이 없으면 gh에 로그인된 계정의 토큰을 쓴다. 리눅스 서버처럼 gh 로그인이 없는 곳에서는 파일을 둔다.
set -eu
# claude는 USER가 없으면 이 컴퓨터의 로그인(macOS 키체인)을 읽지 못한다. cron이나 env -i처럼 USER를 주지 않는 곳을 위해 채운다
USER=${USER:-$(id -un)}
export USER
cmd=${1:-poll}
[ $# -gt 0 ] && shift
conf="$HOME/.config/factory"
# 이 폴더가 없으면 로그를 둘 곳도 없어 까닭은 표준 오류로만 나간다(cron은 메일로, systemd는 journalctl로 남긴다)
cd "$HOME/factory-projects"
case "$cmd" in
  poll) log=poll.log ;;
  *) log="$cmd-cron.log" ;;
esac
# 터미널이 아니면 아래의 출력과 오류를 모두 로그로 보낸다. 토큰 파일을 읽지 못한 까닭도 로그에 남는다
if [ ! -t 1 ]; then
  exec >> "$log" 2>&1
fi

# 토큰 파일은 공백, 탭, CR, 줄바꿈을 모두 지우고 읽는다(토큰과 웹훅 주소에는 공백이 없다). 없거나 비어 있으면 빈 글이다
secret() {
  [ -f "$1" ] || return 0
  tr -d ' \t\r\n' < "$1"
}
tok=$(secret "$conf/claude-oauth-token")
if [ -n "$tok" ]; then
  CLAUDE_CODE_OAUTH_TOKEN=$tok
  export CLAUDE_CODE_OAUTH_TOKEN
fi
GITHUB_TOKEN=$(secret "$conf/github-token")
# gh에 계정이 둘 이상 로그인돼 있으면 계정을 적지 않은 gh auth token은 활성 계정의 토큰을 낸다. 대상 레포의 계정으로 고정한다
if [ -z "$GITHUB_TOKEN" ] && ! GITHUB_TOKEN=$(gh auth token -u <계정> 2>/dev/null); then
  echo "$(date '+%F %T') GitHub 토큰이 없습니다: $conf/github-token을 두거나 gh auth login을 합니다" >&2
  exit 1
fi
export GITHUB_TOKEN
hook=$(secret "$conf/digest-webhook")
if [ -n "$hook" ]; then
  DIGEST_WEBHOOK=$hook
  export DIGEST_WEBHOOK
fi
CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1   # 자동 업데이트와 텔레메트리를 끈다
export CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC
unset ANTHROPIC_API_KEY   # 있으면 claude -p가 구독을 두고 이 키로 과금한다
exec factory -C . "$cmd" "$@"
