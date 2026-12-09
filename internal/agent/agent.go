// Package agent는 에이전트 역할을 바깥 명령으로 채운다.
package agent

import (
	"context"
	"fmt"
	"strings"

	"software-factory/internal/runner"
)

// Command는 정해 둔 명령을 작업 폴더에서 실행하고 지시를 표준 입력으로 넘긴다.
// 예: ["claude", "-p", "--permission-mode", "acceptEdits"]. 어디서 실행할지는 Runner가 정한다.
type Command struct {
	Argv   []string
	Runner runner.Runner
}

const errTail = 2000

func (c Command) Run(ctx context.Context, dir, prompt string) (string, error) {
	out, exit, err := c.Runner.Run(ctx, dir, runner.PhaseAgent, c.Argv, prompt)
	if err != nil {
		return out, err
	}
	if exit != 0 {
		msg := strings.TrimSpace(out)
		if len(msg) > errTail {
			msg = msg[len(msg)-errTail:]
		}
		return out, fmt.Errorf("에이전트 명령이 코드 %d로 끝났습니다: %s", exit, msg)
	}
	return out, nil
}
