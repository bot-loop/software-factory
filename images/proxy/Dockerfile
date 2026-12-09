# 에이전트 컨테이너가 허용한 호스트로만 나가게 하는 프록시.
# 빌드: docker build -t devloop-proxy images/proxy
FROM alpine:3.20
RUN apk add --no-cache tinyproxy
COPY entrypoint.sh /entrypoint.sh
USER nobody
ENTRYPOINT ["/entrypoint.sh"]
