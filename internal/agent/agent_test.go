package agent

import "testing"

func TestParse(t *testing.T) {
	cases := []struct {
		name, out string
		want      Result
	}{
		{"JSON", `{"type":"result","result":"끝","total_cost_usd":0.1234,"num_turns":7}`, Result{Text: "끝", CostMicros: 123400, Turns: 7}},
		{"앞뒤 공백", "\n {\"result\":\"끝\"}\n", Result{Text: "끝"}},
		{"글자", "끝났습니다", Result{Text: "끝났습니다"}},
		{"result 없음", `{"total_cost_usd":1}`, Result{Text: `{"total_cost_usd":1}`}},
		{"result가 글자 아님", `{"result":3}`, Result{Text: `{"result":3}`}},
		{"깨진 JSON", `{"result":"끝"`, Result{Text: `{"result":"끝"`}},
		{"JSON 뒤에 글", `{"result":"끝"} 그리고`, Result{Text: `{"result":"끝"} 그리고`}},
		{"비용 형이 다름", `{"result":"끝","total_cost_usd":"0.1","num_turns":2}`, Result{Text: "끝", Turns: 2}},
		{"음수 비용", `{"result":"끝","total_cost_usd":-1}`, Result{Text: "끝"}},
	}
	for _, c := range cases {
		if got := Parse(c.out); got != c.want {
			t.Errorf("%s: %+v, 기대 %+v", c.name, got, c.want)
		}
	}
}
