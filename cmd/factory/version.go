package main

import (
	"context"
	"errors"
	"fmt"
	"runtime/debug"
	"strings"
	"time"

	"software-factory/internal/runner"
)

// factoryVersion은 빌드 정보의 커밋이다. 작업 트리가 더러웠으면 -dirty를 붙이고, VCS 정보가 없으면(go test, go run) 모듈 버전을 쓴다.
func factoryVersion(info *debug.BuildInfo) string {
	if info == nil {
		return ""
	}
	var revision, modified string
	for _, s := range info.Settings {
		switch s.Key {
		case "vcs.revision":
			revision = s.Value
		case "vcs.modified":
			modified = s.Value
		}
	}
	switch {
	case revision == "":
		return info.Main.Version
	case modified == "true":
		return revision + "-dirty"
	default:
		return revision
	}
}

// agentVersionMax는 저널에 적는 에이전트 버전 글의 상한(바이트)이다.
const agentVersionMax = 200

// agentVersionTimeout은 버전 명령 하나의 상한이다. 멈춘 버전 명령이 실행 상한(max_minutes)을 다 쓰지 않게 한다.
const agentVersionTimeout = 30 * time.Second

// agentVersion은 에이전트 명령의 첫 낱말에 --version만 붙여 검증 단계(네트워크·비밀값 없음)로 돌리고 출력의 첫 줄을 돌려주는 함수를 만든다.
// Docker면 이미지 안의 명령, host면 이 컴퓨터의 명령의 버전이다. agentVersionTimeout을 넘기면 오류다.
func agentVersion(r runner.Runner, argv []string) func(ctx context.Context, dir string) (string, error) {
	return agentVersionWithin(r, argv, agentVersionTimeout)
}

func agentVersionWithin(r runner.Runner, argv []string, timeout time.Duration) func(ctx context.Context, dir string) (string, error) {
	return func(ctx context.Context, dir string) (string, error) {
		ctx, cancel := context.WithTimeout(ctx, timeout)
		defer cancel()
		out, exit, err := r.Run(ctx, dir, runner.PhaseVerify, []string{argv[0], "--version"}, "")
		if err != nil {
			return "", err
		}
		if exit != 0 {
			return "", fmt.Errorf("%s --version이 %d로 끝났습니다", argv[0], exit)
		}
		line, _, _ := strings.Cut(strings.TrimSpace(out), "\n")
		line = strings.TrimSpace(line)
		if line == "" {
			return "", errors.New(argv[0] + " --version의 출력이 비었습니다")
		}
		if len(line) > agentVersionMax {
			line = strings.ToValidUTF8(line[:agentVersionMax], "")
		}
		return line, nil
	}
}
