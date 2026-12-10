package agent

import "testing"

// modelUsage의 모델 이름을 이름순으로 쉼표로 잇는다. 오류 결과에서도 읽는다.
func TestParse_Model(t *testing.T) {
	cases := map[string]string{
		`{"result":"끝","modelUsage":{"claude-sonnet-4-5":{"costUSD":0.01},"claude-haiku-4-5":{"costUSD":0.001}}}`: "claude-haiku-4-5,claude-sonnet-4-5",
		`{"is_error":true,"subtype":"error_max_turns","modelUsage":{"claude-opus-4-5":{}}}`:                       "claude-opus-4-5",
		`{"result":"끝"}`:                  "",
		`{"result":"끝","modelUsage":"x"}`: "",
		`모델: {"modelUsage":{"a":{}}}`:     "",
	}
	for out, want := range cases {
		if got := Parse(out).Model; got != want {
			t.Errorf("%s: 모델 = %q, 기대 %q", out, got, want)
		}
	}
}
