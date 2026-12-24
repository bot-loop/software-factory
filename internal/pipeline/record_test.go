package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"unicode/utf8"

	"software-factory/internal/core"
	"software-factory/internal/localmd"
)

// reviewerSays는 시도마다 차례로 답한다. 답이 모자라면 마지막 답을 되풀이한다.
func reviewerSays(answers ...string) core.Agent {
	n := 0
	return core.AgentFunc(func(context.Context, string, string) (string, error) {
		a := answers[min(n, len(answers)-1)]
		n++
		return a, nil
	})
}

func TestRun_RecordsReviewIssuesPerAttempt(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	dir := t.TempDir()
	d.Memory = localmd.Memory{Dir: dir}
	d.Agent = writer(f, "ok\n", "ok ok\n")
	d.Reviewer = reviewerSays(
		`{"verdict":"request_changes","issues":["ok를 두 번 적어야 함","끝에 줄바꿈"]}`,
		`{"verdict":"approve","issues":[]}`,
	)

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	raw, err := os.ReadFile(filepath.Join(dir, "runs", "T-1.md"))
	if err != nil {
		t.Fatal(err)
	}
	got := string(raw)
	if !strings.HasPrefix(got, "### ") || !strings.Contains(got, "- 검토 요청: cr://factory/T-1") {
		t.Errorf("기록 머리줄 모양이 바뀜:\n%s", got)
	}
	if !strings.Contains(got, "\n시도 1 리뷰 지적:\n  - ok를 두 번 적어야 함\n  - 끝에 줄바꿈\n") {
		t.Errorf("기록에 시도 1 리뷰 지적이 없음:\n%s", got)
	}
	if strings.Contains(got, "시도 2") {
		t.Errorf("승인한 시도를 남김:\n%s", got)
	}
}

func TestRun_RecordsReviewIssuesWhenStopped(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n", "ok\n", "ok\n")
	d.Reviewer = reviewerSays(`{"verdict":"request_changes","issues":["아직 아님"]}`)

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomeEscalated {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if len(f.records) != 1 {
		t.Fatalf("기록 = %+v", f.records)
	}
	notes := f.records[0].Notes
	want := []string{"시도 1 리뷰 지적:\n  - 아직 아님", "시도 2 리뷰 지적:\n  - 아직 아님", "시도 3 리뷰 지적:\n  - 아직 아님"}
	if len(notes) != 4 || !strings.HasPrefix(notes[0], "3번 구현했지만") || strings.Join(notes[1:], "|") != strings.Join(want, "|") {
		t.Errorf("메모 = %q", notes)
	}
}

func TestRework_RecordsHumanFeedback(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n", "ok ok\n")
	ctx := context.Background()
	if res, err := Run(ctx, d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("첫 실행 = %+v, 오류 = %v", res, err)
	}
	if len(f.records) != 1 || len(f.records[0].Notes) != 0 {
		t.Errorf("수정 요청이 없는 실행의 메모 = %q", f.records[0].Notes)
	}

	f.feedback = []core.Feedback{{Author: "me", Body: "두 번 적어 주세요\n\n둘째 문단<!-- 숨김 -->", Path: "hello.txt", Line: 1}}
	if results, err := Poll(ctx, d, 0); err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Fatalf("재작업 = %+v, 오류 = %v", results, err)
	}
	if len(f.records) != 2 {
		t.Fatalf("기록 = %+v", f.records)
	}
	want := []string{"사람의 수정 요청:\n  - me (hello.txt:1): 두 번 적어 주세요\n  둘째 문단"}
	if got := f.records[1].Notes; strings.Join(got, "|") != strings.Join(want, "|") {
		t.Errorf("재작업 기록 메모 = %q, 기대 %q", got, want)
	}
}

func TestRunNote_ClipsAt2000Chars(t *testing.T) {
	t.Parallel()
	var d Deps
	note := d.runNote("사람의 수정 요청:", strings.Repeat("가", 3000))
	if n := utf8.RuneCountInString(note); n != 2001 || !strings.HasSuffix(note, "가…") {
		t.Errorf("메모 길이 = %d, 끝 = %q", n, note[len(note)-10:])
	}
	if short := d.runNote("시도 1 리뷰 지적:", "- 짧음"); short != "시도 1 리뷰 지적:\n  - 짧음" {
		t.Errorf("짧은 메모 = %q", short)
	}
}
