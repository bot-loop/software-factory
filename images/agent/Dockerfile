# Claude Code와 빌드 도구가 든 에이전트 이미지.
# 빌드: docker build -t devloop-agent images/agent
#       docker build -t devloop-agent-java --build-arg JAVA=17 images/agent
#       docker build -t devloop-agent-go   --build-arg GO_VERSION=1.24.4 images/agent
FROM node:22-bookworm-slim

RUN apt-get update \
 && apt-get install -y --no-install-recommends git ca-certificates curl ripgrep \
 && rm -rf /var/lib/apt/lists/*

RUN npm install -g @anthropic-ai/claude-code && npm cache clean --force

ARG JAVA=
RUN if [ -n "$JAVA" ]; then \
      apt-get update \
   && apt-get install -y --no-install-recommends "openjdk-${JAVA}-jdk-headless" \
   && rm -rf /var/lib/apt/lists/*; \
    fi

ARG GO_VERSION=
RUN if [ -n "$GO_VERSION" ]; then \
      curl -fsSL "https://go.dev/dl/go${GO_VERSION}.linux-$(dpkg --print-architecture).tar.gz" | tar -C /usr/local -xz; \
    fi
ENV PATH="${PATH}:/usr/local/go/bin"

# devloop은 호스트 사용자 ID로 실행하고 HOME을 /home/agent로 마운트한다. 이미지에 사용자를 만들지 않는다.
WORKDIR /work
