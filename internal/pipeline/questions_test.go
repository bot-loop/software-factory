package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
)

func TestQuestions(t *testing.T) {
	t.Parallel()
	answer := "살펴봤습니다.\nFACTORY_QUESTION: 응답은 JSON인가요?\n  FACTORY_QUESTION:   오류 코드는 무엇인가요?  \nFACTORY_QUESTION:\n문장 안의 FACTORY_QUESTION: 는 세지 않음\n"
	if got, want := Questions(answer), []string{"응답은 JSON인가요?", "오류 코드는 무엇인가요?"}; !slices.Equal(got, want) {
		t.Errorf("Questions = %q, 기대 %q", got, want)
	}
	if got := Questions("질문 없음"); got != nil {
		t.Errorf("Questions = %q, nil이어야 함", got)
	}
}

func TestImplementPrompt_Questions(t *testing.T) {
	t.Parallel()
	on := ImplementPrompt(ready("T-1"), "", "", "", []string{"AGENTS.md"}, true)
	if !strings.Contains(on, "`FACTORY_QUESTION: <질문>`") {
		t.Errorf("켠 지시에 질문 규칙이 없음:\n%s", on)
	}
	off := ImplementPrompt(ready("T-1"), "", "", "", []string{"AGENTS.md"}, false)
	if strings.Contains(off, QuestionMarker) {
		t.Errorf("끈 지시에 질문 규칙이 들어감:\n%s", off)
	}
}

// asking은 파일 하나를 바꾸고 answer를 답하는 에이전트다.
func asking(f *fakes, answer string) core.Agent {
	return core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		return answer, os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok\n"), 0o644)
	})
}

func TestRun_AskQuestionsStopsAndCommentsQuestions(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.AskQuestions = true
	d.Agent = asking(f, "FACTORY_QUESTION: 응답은 JSON인가요?\nFACTORY_QUESTION: 오류 코드는 무엇인가요?\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeBlocked || res.Attempts != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	comments := strings.Join(f.tracker.comments["T-1"], "\n")
	for _, want := range []string{"질문", "일감 글에 답을 적고 ready로 되돌려 주세요", "- 응답은 JSON인가요?\n- 오류 코드는 무엇인가요?"} {
		if !strings.Contains(comments, want) {
			t.Errorf("코멘트에 %q가 없음:\n%s", want, comments)
		}
	}
	if st, err := d.Journal.Stats(time.Time{}); err != nil || len(st.Causes) != 1 || st.Causes[0].Cause != core.CauseQuestion {
		t.Errorf("원인 = %+v, 기대 %s, 오류 = %v", st.Causes, core.CauseQuestion, err)
	}
	if !strings.Contains(f.prompts[0], QuestionMarker) {
		t.Error("구현 지시에 질문 규칙이 없음")
	}
	noPush(t, f)
}

// 끄면 질문 표시를 읽지 않고 전처럼 진행한다.
func TestRun_AskQuestionsOffIgnoresMarker(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = asking(f, "FACTORY_QUESTION: 응답은 JSON인가요?\n")

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if strings.Contains(f.prompts[0], QuestionMarker) {
		t.Error("끈 지시에 질문 규칙이 들어감")
	}
}

// 멈춤 표시가 함께 있으면 멈춤이 먼저다.
func TestRun_AskQuestionsBlockedMarkerComesFirst(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.AskQuestions = true
	d.Agent = asking(f, "FACTORY_QUESTION: 응답은 JSON인가요?\nFACTORY_BLOCKED: 완료 조건이 모순\n")

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomeBlocked {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if st, err := d.Journal.Stats(time.Time{}); err != nil || len(st.Causes) != 1 || st.Causes[0].Cause != core.CauseBlocked {
		t.Errorf("원인 = %+v, 기대 %s, 오류 = %v", st.Causes, core.CauseBlocked, err)
	}
}

// 재작업은 사람이 이미 지적을 남긴 실행이라 켜 두어도 질문 규칙을 넣지 않고 질문 표시로 멈추지 않는다.
func TestRework_AskQuestionsDoesNotApply(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		body := "ok\n"
		if len(f.prompts) > 1 {
			body = "ok ok\n"
		}
		return "FACTORY_QUESTION: 두 번 적나요?\n", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte(body), 0o644)
	})
	ctx := context.Background()
	d.AskQuestions = false // 첫 실행은 질문 없이 올린다
	if res, err := Run(ctx, d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("첫 실행 = %+v, 오류 = %v", res, err)
	}
	d.AskQuestions = true
	f.feedback = []core.Feedback{{Author: "me", Body: "두 번 적어 주세요"}}
	results, err := Poll(ctx, d, 0)
	if err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Fatalf("재작업 = %+v, 오류 = %v", results, err)
	}
	if p := f.prompts[len(f.prompts)-1]; strings.Contains(p, QuestionMarker) {
		t.Errorf("재작업 지시에 질문 규칙이 들어감:\n%s", p)
	}
}
