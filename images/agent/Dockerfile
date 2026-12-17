# Claude Code와 빌드 도구가 든 에이전트 이미지.
# 빌드: docker build -t factory-agent images/agent
#       docker build -t factory-agent-java --build-arg JAVA=17 images/agent
#       docker build -t factory-agent-go   --build-arg GO_VERSION=1.27.5 images/agent
#       docker build -t factory-agent-go   --build-arg GO_VERSION=1.27.5 --build-arg GOLANGCI_LINT_VERSION=2.15.0 images/agent
#       docker build -t factory-agent-python --build-arg PYTHON=3 images/agent
#       docker build -t factory-agent --build-arg CLAUDE_CODE_VERSION=2.1.346 images/agent
FROM node:22-bookworm-slim

RUN apt-get update \
 && apt-get install -y --no-install-recommends git ca-certificates curl ripgrep \
 && rm -rf /var/lib/apt/lists/*

# Claude Code는 버전을 고정한다. 기본값은 2026-12-14의 npm stable 태그다.
# 올릴 때는 빌드 인자로 새 버전을 주고 일감 몇 개를 돌려 본 뒤 기본값을 고친다. 실행마다 쓴 버전은 저널 runs.agent_version에 남는다.
ARG CLAUDE_CODE_VERSION=2.1.332
RUN npm install -g "@anthropic-ai/claude-code@${CLAUDE_CODE_VERSION}" && npm cache clean --force

ARG JAVA=
RUN if [ -n "$JAVA" ]; then \
      apt-get update \
   && apt-get install -y --no-install-recommends "openjdk-${JAVA}-jdk-headless" \
   && rm -rf /var/lib/apt/lists/*; \
    fi

# 체크섬은 1.27.5의 것이다(https://go.dev/dl/?mode=json). 다른 버전을 넣으려면 두 값을 함께 준다. 맞지 않으면 빌드가 멈춘다.
ARG GO_VERSION=
ARG GO_SHA256_AMD64=174b28eaedab04ef98bf14ee72d24122d14f66fcde618c76028b61d9f88fff91
ARG GO_SHA256_ARM64=6646f0fca41f88090aef3ebbfc2b93a80b33c329f16f8a140302809eea0ebbdb
RUN if [ -n "$GO_VERSION" ]; then \
      arch="$(dpkg --print-architecture)" \
   && case "$arch" in \
        amd64) sum="$GO_SHA256_AMD64" ;; \
        arm64) sum="$GO_SHA256_ARM64" ;; \
        *) echo "go: 체크섬을 모르는 아키텍처 $arch" >&2; exit 1 ;; \
      esac \
   && curl -fsSL -o /tmp/go.tar.gz "https://go.dev/dl/go${GO_VERSION}.linux-${arch}.tar.gz" \
   && echo "${sum}  /tmp/go.tar.gz" | sha256sum -c - \
   && tar -C /usr/local -xzf /tmp/go.tar.gz \
   && rm /tmp/go.tar.gz; \
    fi
ENV PATH="${PATH}:/usr/local/go/bin"

# golangci-lint는 Go가 있어야 돈다. GO_VERSION과 함께 준다.
# 체크섬은 2.15.0의 것이다. 다른 버전을 넣으려면 그 릴리스의 checksums.txt에서 두 값을 함께 준다. 맞지 않으면 빌드가 멈춘다.
ARG GOLANGCI_LINT_VERSION=
ARG GOLANGCI_LINT_SHA256_AMD64=9b7fe6a6bf6334b98decf8d86b11415ea7889afdabdd1959fdce23af2a9ebcea
ARG GOLANGCI_LINT_SHA256_ARM64=b4d8f17068b35ee6060cc2f69a16fb48740d706fbba81661c318649c114a6998
RUN if [ -n "$GOLANGCI_LINT_VERSION" ]; then \
      arch="$(dpkg --print-architecture)" \
   && case "$arch" in \
        amd64) sum="$GOLANGCI_LINT_SHA256_AMD64" ;; \
        arm64) sum="$GOLANGCI_LINT_SHA256_ARM64" ;; \
        *) echo "golangci-lint: 체크섬을 모르는 아키텍처 $arch" >&2; exit 1 ;; \
      esac \
   && name="golangci-lint-${GOLANGCI_LINT_VERSION}-linux-${arch}" \
   && curl -fsSL -o /tmp/golangci-lint.tar.gz "https://github.com/golangci/golangci-lint/releases/download/v${GOLANGCI_LINT_VERSION}/${name}.tar.gz" \
   && echo "${sum}  /tmp/golangci-lint.tar.gz" | sha256sum -c - \
   && tar -C /usr/local/bin -xzf /tmp/golangci-lint.tar.gz --strip-components=1 "${name}/golangci-lint" \
   && rm /tmp/golangci-lint.tar.gz; \
    fi

# PYTHON=3이면 Debian의 python3 패키지를 넣는다.
ARG PYTHON=
RUN if [ -n "$PYTHON" ]; then \
      apt-get update \
   && apt-get install -y --no-install-recommends "python${PYTHON}" \
   && rm -rf /var/lib/apt/lists/*; \
    fi

# factory는 호스트 사용자 ID로 실행하고 HOME을 /home/agent로 마운트한다. 이미지에 사용자를 만들지 않는다.
WORKDIR /work
