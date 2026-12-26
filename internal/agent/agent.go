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
	"sort"
	"strconv"
	"strings"
	"time"
	"unicode/utf8"

	"software-factory/internal/runner"
)

// Command는 정해 둔 명령을 작업 폴더에서 실행하고 지시를 표준 입력으로 넘긴다.
// 예: ["claude", "-p", "--permission-mode", "acceptEdits"]. 어디서 실행할지는 Runner가 정한다.
type Command struct {
	Argv   []string
	Runner runner.Runner
	// LimitPatterns 중 하나가 실패한 명령의 출력 한 줄에 맞으면 사용량 한도로 끝난 것으로 본다. 비어 있으면 보지 않는다.
	// JSON 출력은 오류 결과의 subtype·errors·api_error·api_error_type만 보고 답 글(result)은 보지 않는다(limitLine)
	LimitPatterns []*regexp.Regexp
	// 실패한 명령의 출력이 TransientPatterns 중 하나에 맞으면 일시 오류로 보고 RetryDelay 뒤 같은 지시로 다시 부른다.
	// JSON 출력은 오류 결과의 subtype과 errors만 보고 답 글(result)은 보지 않는다(transientLine)
	// 다시 부르는 것은 Retries번까지다. 0이면 다시 부르지 않는다
	Retries           int
	RetryDelay        time.Duration
	TransientPatterns []*regexp.Regexp
	Sleep             func(ctx context.Context, d time.Duration) error // 기다리는 방법. nil이면 타이머로 기다린다
	Logf              func(format string, args ...any)                 // 다시 부를 때 남길 진행 로그. nil이면 남기지 않는다
	// Redact는 글에 든 비밀값을 가린다. 오류에 싣는 출력은 가린 뒤에 자른다. 뒤에서 가리면 자르는 자리에 걸린 값의 조각이 남는다.
	// nil이면 가리지 않는다
	Redact func(string) string
}

// DefaultTransientPatterns는 agent.transient_patterns를 적지 않았을 때 쓰는 일시 오류 패턴이다: 과부하, API 5xx, 연결 끊김.
// claude -p의 실제 출력으로는 확인하지 않았다.
var DefaultTransientPatterns = []string{`(?i)overloaded`, `(?i)api error: 5\d\d`, `(?i)(econnreset|etimedout|socket hang up)`}

// DefaultLimitPatterns는 agent.limit_patterns를 적지 않았을 때 쓰는 패턴이다.
// usage_limit_reached는 claude 2.1.346 -p --output-format json이 5시간 한도에 걸렸을 때 낸 실제 출력(2026-12-15)의 api_error 값으로 확인했다.
// 그 출력은 subtype이 success이고 errors가 없으며, 한도 문구(You've hit your 5-hour limit)는 보지 않는 답 글(result)에만 있다.
// hit your ... limit은 Claude Code 문서의 대화형 메시지(You've hit your session limit 등)에서 골랐고 실제 출력으로는 확인하지 않았다.
// 패턴을 하나로 둔 것은 cmd/factory의 TestBuild_LimitPatterns가 기본 패턴이 하나라고 단언하기 때문이다.
var DefaultLimitPatterns = []string{`(?i)hit your (session|weekly|usage) limit|usage_limit_reached`}

// ErrUsageLimit은 에이전트가 사용량 한도에 걸려 끝났다는 뜻이다. 일감의 문제가 아니다.
var ErrUsageLimit = errors.New("사용량 한도")

// LimitError는 사용량 한도로 끝난 에이전트 명령의 오류다. Line은 한도 패턴에 맞은 출력 줄이다.
type LimitError struct {
	Line string
}

func (e *LimitError) Error() string        { return "사용량 한도: " + e.Line }
func (e *LimitError) Is(target error) bool { return target == ErrUsageLimit }

// ErrBudget은 에이전트가 사람이 명령 줄에 건 자기 상한(비용, 턴 수)에 닿아 끝났다는 뜻이다.
var ErrBudget = errors.New("에이전트 상한")

// 에이전트가 자기 상한에 닿아 끝났을 때 JSON 출력의 subtype. Claude Code의 --max-budget-usd, --max-turns다.
const (
	SubtypeMaxBudget = "error_max_budget_usd"
	SubtypeMaxTurns  = "error_max_turns"
)

// BudgetError는 자기 상한으로 끝난 에이전트 명령의 오류다. Subtype은 출력의 subtype이다.
type BudgetError struct {
	Subtype string
}

func (e *BudgetError) Error() string        { return "에이전트 상한: " + e.Subtype }
func (e *BudgetError) Is(target error) bool { return target == ErrBudget }

const errTail = 2000

// Run은 명령을 부른다. 일시 오류로 다시 불렀으면 앞 호출들의 비용과 턴 수를 돌려줄 출력에 더한다(withEarlier).
func (c Command) Run(ctx context.Context, dir, prompt string) (string, error) {
	// 지시 글에는 검증 출력처럼 바깥에서 온 글이 들어간다. 에이전트 명령은 UTF-8만 받으므로
	// (codex exec는 아니면 읽기를 거부한다) 깨진 바이트를 U+FFFD로 바꿔 넘긴다.
	prompt = strings.ToValidUTF8(prompt, "\uFFFD")
	var earlier Result // 다시 부르기 전 호출들의 비용과 턴 수 합
	for retried := 0; ; retried++ {
		raw, exit, err := c.Runner.Run(ctx, dir, runner.PhaseAgent, c.Argv, prompt)
		out := withEarlier(raw, earlier)
		if err != nil {
			return out, err
		}
		if exit == 0 {
			return out, nil
		}
		if line := limitLine(out, c.LimitPatterns); line != "" {
			return out, &LimitError{Line: line}
		}
		if r := Parse(out); r.Subtype == SubtypeMaxBudget || r.Subtype == SubtypeMaxTurns {
			return out, &BudgetError{Subtype: r.Subtype}
		}
		line := transientLine(out, c.TransientPatterns)
		if line == "" || retried >= c.Retries {
			msg := out
			if c.Redact != nil {
				msg = c.Redact(msg)
			}
			msg = strings.TrimSpace(msg)
			if len(msg) > errTail {
				cut := len(msg) - errTail
				for cut < len(msg) && !utf8.RuneStart(msg[cut]) {
					cut++
				}
				msg = msg[cut:]
			}
			note := ""
			if retried > 0 {
				note = fmt.Sprintf(" (일시 오류로 %d번 다시 불렀음)", retried)
			}
			return out, fmt.Errorf("에이전트 명령이 코드 %d로 끝났습니다%s: %s", exit, note, msg)
		}
		r := Parse(raw)
		earlier.CostMicros += r.CostMicros
		earlier.Turns += r.Turns
		if c.Logf != nil {
			c.Logf("에이전트 명령이 일시 오류로 끝나 %s 뒤 다시 부릅니다 (%d/%d): %s", c.RetryDelay, retried+1, c.Retries, line)
		}
		if err := c.wait(ctx); err != nil {
			return out, err
		}
	}
}

// withEarlier는 출력이 JSON 객체이면 total_cost_usd와 num_turns에 earlier의 비용과 턴 수를 더한 출력이다.
// earlier가 0이거나 출력이 JSON 객체가 아니면 그대로 돌려준다. 그때 앞 호출의 몫은 저널에 남지 않는다.
func withEarlier(out string, earlier Result) string {
	if earlier.CostMicros == 0 && earlier.Turns == 0 {
		return out
	}
	fields, ok := jsonObject(out)
	if !ok {
		return out
	}
	now := Parse(out)
	fields["total_cost_usd"] = json.RawMessage(strconv.FormatFloat(float64(now.CostMicros+earlier.CostMicros)/1e6, 'f', -1, 64))
	fields["num_turns"] = json.RawMessage(strconv.Itoa(now.Turns + earlier.Turns))
	var b bytes.Buffer
	enc := json.NewEncoder(&b)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(fields); err != nil {
		return out
	}
	return strings.TrimSpace(b.String())
}

// wait는 다시 부르기 전에 RetryDelay만큼 기다린다. 기다리는 동안 ctx가 끊기면 그 오류를 돌려준다.
func (c Command) wait(ctx context.Context) error {
	if c.Sleep != nil {
		return c.Sleep(ctx, c.RetryDelay)
	}
	t := time.NewTimer(c.RetryDelay)
	defer t.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-t.C:
		return nil
	}
}

// transientLine은 실패한 명령의 출력에서 일시 오류 패턴에 맞는 첫 글이다. 없으면 빈 값이다.
// JSON 객체(출력 전체나 한 줄)는 "is_error": true일 때 subtype과 errors의 글에만 맞춘다. 답 글(result)은 에이전트가 쓴 글이라 보지 않는다.
// JSON이 아닌 줄(표준 오류 등)은 줄 전체에 맞춘다.
func transientLine(out string, patterns []*regexp.Regexp) string {
	return matchLine(out, patterns, errorText)
}

// limitLine은 실패한 명령의 출력에서 한도 패턴에 맞는 첫 글이다. 없으면 빈 값이다.
// transientLine과 같되 JSON 오류 결과에서는 CLI가 채우는 api_error와 api_error_type도 본다.
// 5시간 한도에 걸린 claude -p의 출력은 subtype이 success이고 errors가 없어 한도 신호가 이 두 필드에만 있다.
func limitLine(out string, patterns []*regexp.Regexp) string {
	return matchLine(out, patterns, func(fields map[string]json.RawMessage) string {
		text := errorText(fields)
		if text == "" {
			return ""
		}
		for _, key := range []string{"api_error", "api_error_type"} {
			var v string
			if json.Unmarshal(fields[key], &v) == nil && v != "" {
				text += "\n" + v
			}
		}
		return text
	})
}

// matchLine은 출력에서 패턴에 맞는 첫 글이다. JSON 객체(출력 전체나 한 줄)는 text가 고른 글에만, 그 밖의 줄은 줄 전체에 맞춘다.
func matchLine(out string, patterns []*regexp.Regexp, text func(map[string]json.RawMessage) string) string {
	if fields, ok := jsonObject(out); ok {
		return firstMatch(text(fields), patterns)
	}
	for _, line := range strings.Split(out, "\n") {
		if fields, ok := jsonObject(line); ok {
			line = text(fields)
		}
		if m := firstMatch(line, patterns); m != "" {
			return m
		}
	}
	return ""
}

// errorText는 오류 결과("is_error": true)의 subtype과 errors 글을 줄로 이은 것이다. 오류 결과가 아니면 빈 값이다.
func errorText(fields map[string]json.RawMessage) string {
	var isError bool
	if json.Unmarshal(fields["is_error"], &isError) != nil || !isError {
		return ""
	}
	var subtype string
	_ = json.Unmarshal(fields["subtype"], &subtype) // 형이 맞지 않으면 빈 값
	var errs []string
	if json.Unmarshal(fields["errors"], &errs) != nil {
		var one string
		if json.Unmarshal(fields["errors"], &one) == nil {
			errs = []string{one}
		}
	}
	return strings.Join(append([]string{subtype}, errs...), "\n")
}

// jsonObject는 s 전체가 JSON 객체 하나이면 그 필드다.
func jsonObject(s string) (map[string]json.RawMessage, bool) {
	dec := json.NewDecoder(strings.NewReader(s))
	var fields map[string]json.RawMessage
	if err := dec.Decode(&fields); err != nil || fields == nil || dec.Decode(&struct{}{}) != io.EOF {
		return nil, false
	}
	return fields, true
}

// firstMatch는 출력에서 패턴 중 하나에 맞는 첫 줄이다. 없으면 빈 값이다.
func firstMatch(out string, patterns []*regexp.Regexp) string {
	for _, line := range strings.Split(out, "\n") {
		for _, re := range patterns {
			if re.MatchString(line) {
				return strings.TrimSpace(line)
			}
		}
	}
	return ""
}

// Result는 에이전트 답을 읽은 것이다. CostMicros는 미국 달러 × 1,000,000이다.
// Subtype은 JSON 출력의 subtype이다(success, error_max_budget_usd 등). 모르면 빈 값이다.
// Model은 JSON 출력의 modelUsage에 든 모델 이름을 이름순으로 쉼표로 이은 것이다. 모르면 빈 값이다.
type Result struct {
	Text       string
	CostMicros int64
	Turns      int
	Subtype    string
	Model      string
}

// Parse는 에이전트 출력을 읽는다. codex exec --json의 이벤트 줄이 있으면 parseCodex로 읽는다.
// 그 밖에는 claude -p --output-format json처럼 출력 전체가 JSON 객체 하나이고 result가 글자이면
// result가 답이고 total_cost_usd, num_turns, subtype을 함께 읽는다. 비용과 턴 수는 형이 맞지 않으면 0으로 둔다.
// result가 없어도 "is_error": true인 오류 결과면 세 값을 읽고 답은 출력 그대로 둔다. 상한에 닿아 끝난 실행에도 든 비용이 있기 때문이다.
// 그 밖의 출력은 그대로 답이고 비용과 턴 수는 0이다. JSON으로 읽지 못하는 것을 오류로 보지 않는다.
func Parse(out string) Result {
	plain := Result{Text: out}
	if r, ok := parseCodex(out); ok {
		return r
	}
	fields, ok := jsonObject(out)
	if !ok {
		return plain
	}
	var r Result
	var isError bool
	switch {
	case json.Unmarshal(fields["result"], &r.Text) == nil && bytes.HasPrefix(bytes.TrimSpace(fields["result"]), []byte(`"`)):
	case json.Unmarshal(fields["is_error"], &isError) == nil && isError:
		r.Text = out
	default:
		return plain
	}
	_ = json.Unmarshal(fields["subtype"], &r.Subtype) // 형이 맞지 않으면 빈 값
	var cost float64
	if json.Unmarshal(fields["total_cost_usd"], &cost) == nil && cost > 0 {
		r.CostMicros = int64(math.Round(cost * 1e6))
	}
	var turns int
	if json.Unmarshal(fields["num_turns"], &turns) == nil && turns > 0 {
		r.Turns = turns
	}
	var usage map[string]json.RawMessage
	if json.Unmarshal(fields["modelUsage"], &usage) == nil {
		models := make([]string, 0, len(usage))
		for name := range usage {
			models = append(models, name)
		}
		sort.Strings(models)
		r.Model = strings.Join(models, ",")
	}
	return r
}

// codexEvent는 codex exec --json이 줄마다 내는 이벤트에서 읽는 필드다.
// 이벤트 이름과 필드는 https://learn.chatgpt.com/docs/non-interactive-mode 의 예시를 따랐다.
type codexEvent struct {
	Type string `json:"type"`
	Item struct {
		Type string          `json:"type"`
		Text json.RawMessage `json:"text"`
	} `json:"item"`
}

// parseCodex는 codex exec --json의 출력을 읽는다. thread.·turn.·item.으로 시작하는 type의 JSON 줄이 하나라도 있어야 Codex 출력으로 본다.
// 답은 마지막 item.completed 가운데 item.type이 agent_message인 것의 text다. 없으면 출력 그대로가 답이다.
// 턴 수는 turn.completed의 개수다. Codex는 비용을 내지 않아 비용은 0이다. JSON이 아닌 줄(표준 오류)은 건너뛴다.
func parseCodex(out string) (Result, bool) {
	r := Result{Text: out}
	seen := false
	for line := range strings.SplitSeq(out, "\n") {
		var ev codexEvent
		if json.Unmarshal([]byte(strings.TrimSpace(line)), &ev) != nil {
			continue
		}
		prefix, _, found := strings.Cut(ev.Type, ".")
		if !found || (prefix != "thread" && prefix != "turn" && prefix != "item") {
			continue
		}
		seen = true
		switch {
		case ev.Type == "turn.completed":
			r.Turns++
		case ev.Type == "item.completed" && ev.Item.Type == "agent_message":
			var text string
			if json.Unmarshal(ev.Item.Text, &text) == nil {
				r.Text = text
			}
		}
	}
	return r, seen
}
