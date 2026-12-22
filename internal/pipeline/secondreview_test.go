package pipeline

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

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
	t.Parallel()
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
	t.Parallel()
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
	t.Parallel()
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
	t.Parallel()
	p := SecondReviewPrompt(ready("T-1"), "+ok", "verify 출력", "테스트 집계", "", false)
	for _, want := range []string{"입력 경계", "오류 처리", "자원 정리", "보안:", "빠진 검사", "배포 환경을 짐작해야", "완료 조건을 충족하는지는 다른 리뷰어가 본다", `"verdict"`} {
		if !strings.Contains(p, want) {
			t.Errorf("두 번째 리뷰 지시에 %q가 없음:\n%s", want, p)
		}
	}
	if p == ReviewPrompt(ready("T-1"), "+ok", "verify 출력", "테스트 집계", nil) {
		t.Error("두 번째 리뷰 지시가 첫 리뷰 지시와 같음")
	}
}

// 리뷰 통과는 판정 값으로만 가른다. 빈 지적만 든 request_changes도 다음 시도로 가고, 지시에 대신 쓴 지적이 들어간다.
func TestRun_BlankIssuesRequestChangesGoesToNextAttempt(t *testing.T) {
	t.Parallel()
	const blank = `{"verdict":"request_changes","issues":[""]}`
	for _, second := range []bool{false, true} {
		d, f := setup(t, ready("T-1"))
		d.Agent = writer(f, "ok\n", "ok\n")
		var first, other []string
		if second {
			d.Reviewer = answering(&first, approveJSON)
			d.SecondReviewer = answering(&other, blank, approveJSON)
		} else {
			d.Reviewer = answering(&first, blank, approveJSON)
		}

		res, err := Run(context.Background(), d, "T-1")
		if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
			t.Fatalf("두 번째 리뷰어 %v: 결과 = %+v, 오류 = %v", second, res, err)
		}
		if !strings.Contains(f.prompts[1], NoIssueGiven) {
			t.Errorf("두 번째 리뷰어 %v: 두 번째 구현 지시에 대신 쓴 지적이 없음:\n%s", second, f.prompts[1])
		}
	}
}

func TestParseReview_DropsBlankIssues(t *testing.T) {
	t.Parallel()
	cases := []struct {
		answer string
		issues []string
	}{
		{`{"verdict":"request_changes","issues":[""]}`, []string{NoIssueGiven}},
		{`{"verdict":"request_changes","issues":["줄 3이 틀림"," "]}`, []string{"줄 3이 틀림"}},
		{`{"verdict":"approve","issues":[""]}`, nil},
	}
	for _, c := range cases {
		r, err := ParseReview(c.answer)
		if err != nil || !slices.Equal(r.Issues, c.issues) {
			t.Errorf("ParseReview(%s) = %+v, %v, 기대 지적 %q", c.answer, r, err, c.issues)
		}
	}
	// 지적 목록이 아예 비면 지금처럼 읽지 못한 것이다 (testdata/golden.json).
	if _, err := ParseReview(`{"verdict":"request_changes","issues":[]}`); err == nil {
		t.Error("빈 지적 목록의 request_changes를 읽음")
	}
}

// 리뷰어마다 빈 폴더에서 돈다. 앞 리뷰어나 지난 시도의 리뷰어가 남긴 파일을 보지 않는다.
func TestRun_EachReviewGetsEmptyFolder(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n", "ok\n")
	var seen []int
	leave := func(answers ...string) core.Agent {
		n := 0
		return core.AgentFunc(func(_ context.Context, dir, _ string) (string, error) {
			entries, err := os.ReadDir(dir)
			if err != nil {
				return "", err
			}
			seen = append(seen, len(entries))
			n++
			return answers[min(n, len(answers))-1], os.WriteFile(filepath.Join(dir, fmt.Sprintf("note-%d.txt", len(seen))), []byte("의견"), 0o644)
		})
	}
	d.Reviewer = leave(approveJSON)
	d.SecondReviewer = leave(edgeJSON, approveJSON)

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if !slices.Equal(seen, []int{0, 0, 0, 0}) {
		t.Errorf("리뷰어마다 본 폴더의 파일 수 = %v, 모두 0이어야 함", seen)
	}
}

// 두 번째 리뷰어에는 완료 조건 항목을 넘기지 않는다. 항목별 판정 없이 답해도 읽고, 지시에도 항목 목록이 없다.
func TestRun_SecondReviewerGetsNoCriteria(t *testing.T) {
	t.Parallel()
	task := ready("T-1")
	task.Body = twoCriteria
	d, f := setup(t, task)
	d.ReviewCriteria = true
	d.Agent = writer(f, "ok\n")
	var first, second []string
	d.Reviewer = answering(&first, `{"verdict":"approve","issues":[],"criteria":[true,true]}`)
	d.SecondReviewer = answering(&second, approveJSON)

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if len(second) != 1 || strings.Contains(second[0], "완료 조건 항목") || strings.Contains(second[0], `"criteria"`) {
		t.Errorf("두 번째 리뷰어 지시에 항목별 판정이 들어감:\n%s", second)
	}
}

// 위협 모델이 없으면 지시에 그 절이 없고, 있으면 태그 안 자료로 들어간다.
func TestSecondReviewPrompt_ThreatModel(t *testing.T) {
	t.Parallel()
	none := SecondReviewPrompt(ready("T-1"), "+ok", "v", "n", "", false)
	if strings.Contains(none, "위협 모델") || strings.Contains(none, "threat-model") ||
		!strings.Contains(none, "그렇게 적을 수 없으면 고칠 점이 아니다.\n\n답의 마지막에") {
		t.Errorf("위협 모델이 없는 지시가 바뀜:\n%s", none)
	}
	with := SecondReviewPrompt(ready("T-1"), "+ok", "v", "n", "받아들인 위험: 로컬 사용자", false)
	if !strings.Contains(with, "\n받아들인 위험: 로컬 사용자\n</threat-model-") || !strings.Contains(with, "고칠 점을 빼는 근거로만") {
		t.Errorf("위협 모델 절이 맞지 않음:\n%s", with)
	}
	for _, want := range []string{"「원하지 않는 것」", "항목에 맞아도 고칠 점", "- critical:", "- 모순:"} {
		if !strings.Contains(with, want) {
			t.Errorf("위협 모델 절에 %q가 없음:\n%s", want, with)
		}
	}
}

// 관찰 기간에는 두 번째 리뷰의 보안 지적만 막지 않고 검토 요청 본문과 저널에 남는다. 다른 지적과 기간이 지난 뒤의 지적은 막는다.
func TestRun_SecondReviewObservePeriod(t *testing.T) {
	t.Parallel()
	for name, c := range map[string]struct {
		observing bool
		issues    string
		published bool
	}{
		"관찰 중 보안 지적":  {true, `["보안: 경로 검사 빠짐"]`, true},
		"관찰 중 다른 지적":  {true, `["오류를 삼킴"]`, false},
		"관찰 중 둘이 섞임":  {true, `["보안: 경로 검사 빠짐","오류를 삼킴"]`, false},
		"기간 지난 보안 지적": {false, `["보안: 경로 검사 빠짐"]`, false},
	} {
		d, f := setup(t, ready("T-1"))
		d.Agent = writer(f, "ok\n", "ok\n", "ok\n")
		d.Reviewer = core.AgentFunc(func(context.Context, string, string) (string, error) {
			return `{"verdict":"approve","issues":[]}`, nil
		})
		var prompt string
		d.SecondReviewer = core.AgentFunc(func(_ context.Context, _, p string) (string, error) {
			prompt = p
			return `{"verdict":"request_changes","issues":` + c.issues + `}`, nil
		})
		d.SecondObserveUntil = d.Now().Add(-time.Hour)
		if c.observing {
			d.SecondObserveUntil = d.Now().Add(time.Hour)
		}
		var feedback []string
		agent := d.Agent
		d.Agent = core.AgentFunc(func(ctx context.Context, dir, p string) (string, error) {
			feedback = append(feedback, p)
			return agent.Run(ctx, dir, p)
		})
		res, err := Run(context.Background(), d, "T-1")
		if err != nil {
			t.Fatalf("%s: 오류 = %v", name, err)
		}
		if c.published != (res.Outcome == core.OutcomePublished) {
			t.Errorf("%s: 결과 = %+v", name, res)
		}
		if got := strings.Contains(prompt, "「보안:」으로 시작해"); got != c.observing {
			t.Errorf("%s: 보안 표시 지시 = %v", name, got)
		}
		if c.published {
			body := f.opened[len(f.opened)-1].Body
			if !strings.Contains(body, "관찰 기간") || !strings.Contains(body, "- 보안: 경로 검사 빠짐") {
				t.Errorf("%s: 본문에 관찰한 지적이 없음:\n%s", name, body)
			}
		}
		if name == "관찰 중 둘이 섞임" {
			retry := feedback[len(feedback)-1]
			if !strings.Contains(retry, "오류를 삼킴") || strings.Contains(retry, "경로 검사 빠짐") {
				t.Errorf("다음 지시에는 막는 지적만 있어야 함:\n%s", retry)
			}
		}
	}
}
