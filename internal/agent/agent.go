// Package agent는 에이전트 역할을 바깥 명령으로 채운다.
package agent

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"math"
	"regexp"
	"strings"

	"software-factory/internal/runner"
)

// Command는 정해 둔 명령을 작업 폴더에서 실행하고 지시를 표준 입력으로 넘긴다.
// 예: ["claude", "-p", "--permission-mode", "acceptEdits"]. 어디서 실행할지는 Runner가 정한다.
type Command struct {
	Argv   []string
	Runner runner.Runner
	// LimitPatterns 중 하나가 실패한 명령의 출력 한 줄에 맞으면 사용량 한도로 끝난 것으로 본다. 비어 있으면 보지 않는다
	LimitPatterns []*regexp.Regexp
}

// DefaultLimitPatterns는 agent.limit_patterns를 적지 않았을 때 쓰는 패턴이다.
// Claude Code 문서의 대화형 메시지(You've hit your session limit 등)에서 골랐다. claude -p의 실제 출력으로는 확인하지 않았다.
var DefaultLimitPatterns = []string{`(?i)hit your (session|weekly|usage) limit`}

// ErrUsageLimit은 에이전트가 사용량 한도에 걸려 끝났다는 뜻이다. 일감의 문제가 아니다.
var ErrUsageLimit = errors.New("사용량 한도")

// LimitError는 사용량 한도로 끝난 에이전트 명령의 오류다. Line은 한도 패턴에 맞은 출력 줄이다.
type LimitError struct {
	Line string
}

func (e *LimitError) Error() string        { return "사용량 한도: " + e.Line }
func (e *LimitError) Is(target error) bool { return target == ErrUsageLimit }

const errTail = 2000

func (c Command) Run(ctx context.Context, dir, prompt string) (string, error) {
	out, exit, err := c.Runner.Run(ctx, dir, runner.PhaseAgent, c.Argv, prompt)
	if err != nil {
		return out, err
	}
	if exit != 0 {
		if line := c.limitLine(out); line != "" {
			return out, &LimitError{Line: line}
		}
		msg := strings.TrimSpace(out)
		if len(msg) > errTail {
			msg = msg[len(msg)-errTail:]
		}
		return out, fmt.Errorf("에이전트 명령이 코드 %d로 끝났습니다: %s", exit, msg)
	}
	return out, nil
}

// limitLine은 출력에서 한도 패턴에 맞는 첫 줄이다. 없으면 빈 값이다.
func (c Command) limitLine(out string) string {
	for _, line := range strings.Split(out, "\n") {
		for _, re := range c.LimitPatterns {
			if re.MatchString(line) {
				return strings.TrimSpace(line)
			}
		}
	}
	return ""
}

// Result는 에이전트 답을 읽은 것이다. CostMicros는 미국 달러 × 1,000,000이다.
type Result struct {
	Text       string
	CostMicros int64
	Turns      int
}

// Parse는 에이전트 출력을 읽는다. claude -p --output-format json처럼 출력 전체가 JSON 객체 하나이고 result가 글자이면
// result가 답이고 total_cost_usd와 num_turns를 함께 읽는다. 두 값은 형이 맞지 않으면 0으로 둔다.
// 그 밖의 출력은 그대로 답이고 비용과 턴 수는 0이다. JSON으로 읽지 못하는 것을 오류로 보지 않는다.
func Parse(out string) Result {
	plain := Result{Text: out}
	dec := json.NewDecoder(strings.NewReader(out))
	var fields map[string]json.RawMessage
	if err := dec.Decode(&fields); err != nil || dec.Decode(&struct{}{}) != io.EOF {
		return plain
	}
	var r Result
	if json.Unmarshal(fields["result"], &r.Text) != nil || !bytes.HasPrefix(bytes.TrimSpace(fields["result"]), []byte(`"`)) {
		return plain
	}
	var cost float64
	if json.Unmarshal(fields["total_cost_usd"], &cost) == nil && cost > 0 {
		r.CostMicros = int64(math.Round(cost * 1e6))
	}
	var turns int
	if json.Unmarshal(fields["num_turns"], &turns) == nil && turns > 0 {
		r.Turns = turns
	}
	return r
}
