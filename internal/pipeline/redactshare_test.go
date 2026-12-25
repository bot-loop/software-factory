package pipeline

import (
	"encoding/json"
	"os"
	"strconv"
	"testing"
)

// Rust의 crates/redact와 함께 읽는 사례다. 두 구현이 같은 값을 같은 글로 가리는지 본다.
// 한쪽만 가리는 꼴(Rust의 줄 단위, 공백을 줄인 값, 모양)은 넣지 않는다.
func TestRedact_SharedCases(t *testing.T) {
	t.Parallel()
	raw, err := os.ReadFile("../../testdata/redact/cases.json")
	if err != nil {
		t.Fatal(err)
	}
	var cases []struct {
		Name    string
		Secrets []string
		Text    string
		Want    string
	}
	if err := json.Unmarshal(raw, &cases); err != nil {
		t.Fatal(err)
	}
	if len(cases) < 30 {
		t.Fatalf("사례가 너무 적음: %d", len(cases))
	}
	for _, c := range cases {
		secrets := map[string]string{}
		for i, v := range c.Secrets {
			secrets["S"+strconv.Itoa(i)] = v
		}
		if got := Redact(secrets, c.Text); got != c.Want {
			t.Errorf("%s: 가린 글 = %q, 기대 %q", c.Name, got, c.Want)
		}
	}
}
