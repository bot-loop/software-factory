package agent

import "testing"

// codexRun은 codex exec --json의 출력 모양이다. 이벤트 이름과 필드는 문서의 예시
// (https://learn.chatgpt.com/docs/non-interactive-mode)를 따랐고, 표준 오류의 글 한 줄이 섞여 있다.
const codexRun = `Reading prompt from stdin...
{"type":"thread.started","thread_id":"0199a213-81c0-7800-8aa1-bbab2a035a53"}
{"type":"turn.started"}
{"type":"item.completed","item":{"id":"item_0","type":"reasoning","text":"**검토**"}}
{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"먼저 파일을 봅니다"}}
{"type":"item.completed","item":{"id":"item_2","type":"command_execution","command":"go test ./...","aggregated_output":"{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"가짜\"}}","exit_code":0}}
{"type":"item.completed","item":{"id":"item_3","type":"agent_message","text":"{\"verdict\": \"approve\", \"issues\": []}"}}
{"type":"turn.completed","usage":{"input_tokens":24763,"cached_input_tokens":24448,"output_tokens":122,"reasoning_output_tokens":0}}
`

// codexReal은 codex-cli 0.160.1의 실제 출력이다 (2026-12-15, 빈 폴더, -s read-only, 프롬프트 "say hi in one word"). 표준 오류는 비었다.
const codexReal = `{"type":"thread.started","thread_id":"01a27745-3748-7422-8650-355461202875"}
{"type":"turn.started"}
{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"Hi"}}
{"type":"turn.completed","usage":{"input_tokens":13305,"cached_input_tokens":10880,"cache_write_input_tokens":0,"output_tokens":5,"reasoning_output_tokens":0}}
`

func TestParse_Codex(t *testing.T) {
	cases := []struct {
		name, out string
		want      Result
	}{
		{"실제 출력", codexReal, Result{Text: "Hi", Turns: 1}},
		{"마지막 agent_message가 답", codexRun, Result{Text: `{"verdict": "approve", "issues": []}`, Turns: 1}},
		{"턴 둘", `{"type":"thread.started"}
{"type":"item.completed","item":{"type":"agent_message","text":"하나"}}
{"type":"turn.completed","usage":{}}
{"type":"item.completed","item":{"type":"agent_message","text":"둘"}}
{"type":"turn.completed","usage":{}}`, Result{Text: "둘", Turns: 2}},
		// 마지막 답 글 뒤의 다른 항목(추론, 명령 실행)은 답이 아니다.
		{"답 뒤의 추론", `{"type":"item.completed","item":{"type":"agent_message","text":"답"}}
{"type":"item.completed","item":{"type":"reasoning","text":"생각"}}
{"type":"turn.completed"}`, Result{Text: "답", Turns: 1}},
		// 답 글이 없으면(실패한 턴 등) 출력 그대로가 답이다. 오류 줄을 사람이 볼 수 있게 한다.
		{"답 없음", `{"type":"thread.started"}
{"type":"turn.failed","error":{"message":"boom"}}`, Result{Text: `{"type":"thread.started"}
{"type":"turn.failed","error":{"message":"boom"}}`}},
		// 이벤트가 아닌 JSON 줄만 있으면 Codex 출력으로 보지 않는다.
		{"이벤트 아님", `{"type":"result"}
{"type":"other"}`, Result{Text: `{"type":"result"}
{"type":"other"}`}},
		{"text가 글자 아님", `{"type":"item.completed","item":{"type":"agent_message","text":3}}
{"type":"turn.completed"}`, Result{Text: `{"type":"item.completed","item":{"type":"agent_message","text":3}}
{"type":"turn.completed"}`, Turns: 1}},
	}
	for _, c := range cases {
		if got := Parse(c.out); got != c.want {
			t.Errorf("%s: %+v, 기대 %+v", c.name, got, c.want)
		}
	}
}
