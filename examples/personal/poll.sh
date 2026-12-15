#!/bin/sh
# cron과 launchd가 poll을 돌릴 때 부르는 스크립트. 이 폴더를 ~/factory-projects로 복사했다고 본다.
# 토큰 파일이 없으면 이 컴퓨터에 로그인된 claude(키체인)를 쓴다. 로그인을 못 읽으면 poll이 claude auth status에서 멈추고 poll.log에 남긴다.
# 그때는 구독 토큰을 claude setup-token으로 받아 저장소 밖의 권한 600 파일에 둔다. 이 스크립트와 plist, crontab에는 값을 적지 않는다.
#   mkdir -p ~/.config/factory && (umask 077 && cat > ~/.config/factory/claude-oauth-token)   # 토큰을 붙여 넣고 Ctrl-D
# 파일이 있으면 claude가 키체인 로그인 대신 이 토큰을 쓴다. 명령에 --bare를 붙이면 토큰을 읽지 않는다.
set -eu
token_file="$HOME/.config/factory/claude-oauth-token"
if [ -f "$token_file" ]; then
  CLAUDE_CODE_OAUTH_TOKEN=$(cat "$token_file")
  export CLAUDE_CODE_OAUTH_TOKEN
fi
# gh에 계정이 둘 이상 로그인돼 있으면 계정을 적지 않은 gh auth token은 활성 계정의 토큰을 낸다. 대상 레포의 계정으로 고정한다
GITHUB_TOKEN=$(gh auth token -u <계정>)
CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1   # 자동 업데이트와 텔레메트리를 끈다
export GITHUB_TOKEN CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC
unset ANTHROPIC_API_KEY   # 있으면 claude -p가 구독을 두고 이 키로 과금한다
cd "$HOME/factory-projects"
exec factory -C . poll >> poll.log 2>&1
