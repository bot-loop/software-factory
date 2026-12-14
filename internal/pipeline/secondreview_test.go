package pipeline

import (
	"context"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/core"
	"software-factory/internal/journal"
)

const (
	approveJSON = `{"verdict":"approve","issues":[]}`
	edgeJSON    = `{"verdict":"request_changes","issues":["빈 입력에서 줄 1이 패닉"]}`
)

// answering은 부를 때마다 answers를 차례로 돌려주고 받은 지시를 prompts에 모으는 리뷰어다.
func answering(prompts *[]string, answers ...string) core.Agent {
	return core.AgentFunc(func(_ context.Context, _, prompt string) (string, error) {
		*prompts = append(*prompts, prompt)
		return answers[min(len(*prompts), len(answers))-1], nil
	})
}

func TestRun_SecondReviewerRequestsChangesThenApproves(t *testing.T) {
	d, f := setup(t, ready("T-1"))
	db := costJournal(t, &d)
	d.Agent = writer(f, "ok\n", "ok\n")
	var first, second []string
	d.Reviewer = answering(&first, `살펴봤습니다. {"verdict":"approve","issues":[]}`)
	d.SecondReviewer = answering(&second, edgeJSON, approveJSON)

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if !strings.Contains(f.prompts[1], "빈 입력에서 줄 1이 패닉") {
		t.Errorf("두 번째 구현 지시에 두 번째 리뷰어의 지적이 없음:\n%s", f.prompts[1])
	}
	if got := stepResults(t, db, journal.StepReview2); !slices.Equal(got, []bool{false, true}) {
		t.Errorf("review2 단계 = %v", got)
	}
	if got := stepResults(t, db, journal.StepReview); !slices.Equal(got, []bool{true, true}) {
		t.Errorf("review 단계 = %v", got)
	}
	if strings.Contains(second[0], "살펴봤습니다") {
		t.Error("두 번째 리뷰어 지시에 첫 리뷰어의 답이 들어감")
	}
	if !strings.Contains(second[0], "+ok") {
		t.Errorf("두 번째 리뷰어 지시에 diff가 없음:\n%s", second[0])
	}
}

// 첫 리뷰어가 고칠 점을 내면 두 번째 리뷰어는 부르지 않는다.
func TestRun_SecondReviewerRunsOnlyAfterFirstApproves(t *testing.T) {
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n", "ok\n")
	var first, second []string
	d.Reviewer = answering(&first, `{"verdict":"request_changes","issues":["완료 조건 미충족"]}`, approveJSON)
	d.SecondReviewer = answering(&second, approveJSON)

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if len(first) != 2 || len(second) != 1 {
		t.Errorf("첫 리뷰어 %d번, 두 번째 %d번 부름. 2번과 1번이어야 함", len(first), len(second))
	}
}

func TestRun_SecondReviewerUnreadableFails(t *testing.T) {
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")
	var first, second []string
	d.Reviewer = answering(&first, approveJSON)
	d.SecondReviewer = answering(&second, "좋아 보입니다")

	res, err := Run(context.Background(), d, "T-1")
	if err == nil || res.Outcome != core.OutcomeFailed {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	noPush(t, f)
}

func TestSecondReviewPrompt(t *testing.T) {
	p := SecondReviewPrompt(ready("T-1"), "+ok", "verify 출력", "테스트 집계")
	for _, want := range []string{"입력 경계", "오류 처리", "자원 정리", "완료 조건을 충족하는지는 다른 리뷰어가 본다", `"verdict"`} {
		if !strings.Contains(p, want) {
			t.Errorf("두 번째 리뷰 지시에 %q가 없음:\n%s", want, p)
		}
	}
	if p == ReviewPrompt(ready("T-1"), "+ok", "verify 출력", "테스트 집계", nil) {
		t.Error("두 번째 리뷰 지시가 첫 리뷰 지시와 같음")
	}
}
