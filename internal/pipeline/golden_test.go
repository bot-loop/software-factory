package pipeline

import (
	"encoding/json"
	"os"
	"testing"
)

// 골든 파일은 언어와 무관한 입출력 쌍이다. 다른 언어로 다시 짜도 같은 파일로 맞춰 볼 수 있다.
type golden struct {
	SpecGate []struct {
		Body string `json:"body"`
		OK   bool   `json:"ok"`
	} `json:"spec_gate"`
	Sanitize []struct {
		In  string `json:"in"`
		Out string `json:"out"`
	} `json:"sanitize"`
	Review []struct {
		Answer  string `json:"answer"`
		Verdict string `json:"verdict"` // 빈 값이면 읽지 못해 오류여야 한다
	} `json:"review"`
	Blocked []struct {
		Answer  string `json:"answer"`
		Reason  string `json:"reason"`
		Blocked bool   `json:"blocked"`
	} `json:"blocked"`
}

func TestGolden(t *testing.T) {
	t.Parallel()
	raw, err := os.ReadFile("../../testdata/golden.json")
	if err != nil {
		t.Fatal(err)
	}
	var g golden
	if err := json.Unmarshal(raw, &g); err != nil {
		t.Fatal(err)
	}
	if len(g.SpecGate) == 0 || len(g.Sanitize) == 0 || len(g.Review) == 0 || len(g.Blocked) == 0 {
		t.Fatal("골든 파일에 빈 절이 있음")
	}
	for _, c := range g.SpecGate {
		if got := SpecProblem(c.Body, nil) == ""; got != c.OK {
			t.Errorf("SpecProblem(%q) 통과 = %v, 기대 %v", c.Body, got, c.OK)
		}
	}
	for _, c := range g.Sanitize {
		if got := Sanitize(c.In); got != c.Out {
			t.Errorf("Sanitize(%q) = %q, 기대 %q", c.In, got, c.Out)
		}
	}
	for _, c := range g.Review {
		r, err := ParseReview(c.Answer)
		if (err != nil) != (c.Verdict == "") || r.Verdict != c.Verdict {
			t.Errorf("ParseReview(%q) = %q, %v, 기대 %q", c.Answer, r.Verdict, err, c.Verdict)
		}
	}
	for _, c := range g.Blocked {
		if reason, blocked := BlockedReason(c.Answer); reason != c.Reason || blocked != c.Blocked {
			t.Errorf("BlockedReason(%q) = %q, %v", c.Answer, reason, blocked)
		}
	}
}
