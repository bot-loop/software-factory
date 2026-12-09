#!/bin/sh
# ALLOW에 적힌 호스트(쉼표로 구분)의 443 포트로만 나가게 하는 프록시.
set -eu
: "${ALLOW:?ALLOW가 비어 있습니다}"
: > /tmp/filter
echo "$ALLOW" | tr ',' '\n' | while read -r host; do
  [ -n "$host" ] || continue
  printf '^%s$\n' "$(printf '%s' "$host" | sed 's/[.]/\\./g')" >> /tmp/filter
done
cat > /tmp/tinyproxy.conf <<CONF
Port 8888
Listen 0.0.0.0
Timeout 600
MaxClients 100
Filter "/tmp/filter"
FilterType ere
FilterDefaultDeny Yes
ConnectPort 443
LogLevel Connect
CONF
exec tinyproxy -d -c /tmp/tinyproxy.conf
