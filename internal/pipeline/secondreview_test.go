package pipeline

import (
	"context"
	"encoding/json"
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

// 대상 레포의 threat_model 파일 내용은 두 번째 리뷰 지시에만 들어간다.
func TestRun_ThreatModelReachesSecondReviewerOnly(t *testing.T) {
	t.Parallel()
	const threat = "받아들인 위험: 로컬 사용자"
	d, f := setup(t, ready("T-1"))
	for name, body := range map[string]string{
		".factory.yaml": "verify:\n  - test -f hello.txt\nthreat_model: threat.md\n",
		"threat.md":     threat + "\n",
	} {
		if err := os.WriteFile(filepath.Join(f.origin, name), []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	git(t, f.origin, "add", "-A")
	git(t, f.origin, "commit", "--quiet", "-m", "위협 모델")
	d.Agent = writer(f, "ok\n")
	var first, second []string
	d.Reviewer = answering(&first, approveJSON)
	d.SecondReviewer = answering(&second, approveJSON)

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if len(second) != 1 || !strings.Contains(second[0], threat) {
		t.Errorf("두 번째 리뷰 지시에 위협 모델이 없음:\n%s", second)
	}
	if len(first) != 1 || strings.Contains(first[0], threat) {
		t.Errorf("첫 리뷰 지시에 위협 모델이 들어감:\n%s", first)
	}
}

// 관찰 기간에도 첫 리뷰어의 보안 지적은 막는다. 관찰은 두 번째 리뷰에만 해당한다.
func TestRun_FirstReviewerSecurityIssueBlocksWhileObserving(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n", "ok\n")
	d.SecondObserveUntil = d.Now().Add(time.Hour)
	var first, second []string
	d.Reviewer = answering(&first, changesJSON(t, "보안: 경로 검사 빠짐"), approveJSON)
	d.SecondReviewer = answering(&second, approveJSON)

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if len(second) != 1 {
		t.Errorf("두 번째 리뷰어를 %d번 부름. 첫 리뷰어가 승인한 뒤 1번이어야 함", len(second))
	}
	if !strings.Contains(f.prompts[1], "보안: 경로 검사 빠짐") {
		t.Errorf("다음 구현 지시에 첫 리뷰어의 지적이 없음:\n%s", f.prompts[1])
	}
	if body := f.opened[0].Body; strings.Contains(body, "관찰 기간") {
		t.Errorf("첫 리뷰어의 지적이 관찰 항목으로 남음:\n%s", body)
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

// observedRun은 관찰 기간에 두 번째 리뷰어가 reviews를 차례로 답하게 돌린 뒤 검토 요청 본문을 돌려준다. 시도 수는 답의 수와 같아야 한다.
func observedRun(t *testing.T, secrets map[string]string, keys []string, reviews ...string) string {
	t.Helper()
	d, f := setup(t, ready("T-1"))
	d.Secrets = secrets
	d.Agent = writer(f, slices.Repeat([]string{"ok\n"}, len(reviews))...)
	d.SecondObserveUntil = d.Now().Add(time.Hour)
	var first, second, keyed []string
	d.Reviewer = answering(&first, approveJSON)
	d.SecondReviewer = answering(&second, reviews...)
	if len(keys) > 0 {
		d.Keyer = answering(&keyed, keys...)
	}
	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != len(reviews) {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	return f.opened[0].Body
}

// changesJSON은 지적 issues를 든 request_changes 답이다.
func changesJSON(t *testing.T, issues ...string) string {
	t.Helper()
	b, err := json.Marshal(Review{Verdict: VerdictRequestChanges, Issues: issues})
	if err != nil {
		t.Fatal(err)
	}
	return string(b)
}

// 모델이 쓴 지적의 비밀값, 언급, 이슈 참조는 검토 요청 본문에 원문으로 남지 않는다.
// 스쿼시 병합의 커밋 메시지에 본문이 그대로 들어갈 수 있어 코드 블록에 넣는 것만으로는 부족하다.
func TestRun_ObservedIssueIsCleanedInBody(t *testing.T) {
	t.Parallel()
	const urlSecret = "pw12345@db#7" // 언급과 참조를 끊은 뒤에는 글자 그대로 찾을 수 없는 값
	const crlfSecret = "a\r\nb-crlf" // 숨은 글을 지우면 CR이 빠지는 값
	cases := []struct{ issue, gone, want string }{
		{"보안: @user 확인", "@user", "- 보안: @ user 확인"},
		{"보안: Closes #1", "Closes #1", "- 보안: Closes # 1"},
		{"보안: fixes a/b#12", "b#12", "- 보안: fixes a/b# 12"},
		{"보안: resolves gh-3", "gh-3", "- 보안: resolves gh- 3"},
		{"보안: Closes https://github.com/a/b/issues/4", "issues/4", "- 보안: Closes https://github.com/a/b/issues/ 4"},
		{"보안: https://github.com/a/b/pull/5", "pull/5", "- 보안: https://github.com/a/b/pull/ 5"},
		{"보안: high-1 등급", "high- 1", "- 보안: high-1 등급"},
		{"보안: 토큰 " + fakeSecret + " 노출", fakeSecret, "- 보안: 토큰 *** 노출"},
		{"보안: 주소 " + urlSecret + " 노출", "pw12345", "- 보안: 주소 *** 노출"},
		{"보안: 키 " + crlfSecret + " 노출", "b-crlf", "- 보안: 키 *** 노출"},
		{"보안: 가른 언급 @\u200bhidden <!-- 숨김 -->끝", "\u200b", "- 보안: 가른 언급 @ hidden 끝"},
		{"보안: 가른 값 " + fakeSecret[:5] + "\u200b" + fakeSecret[5:], fakeSecret[5:], "- 보안: 가른 값 ***"},
		{"보안: 첫 줄\n```\n# 제목", "\n# 제목", "- 보안: 첫 줄 ``` # 제목"},
	}
	var issues, want []string
	for _, c := range cases {
		issues, want = append(issues, c.issue), append(want, c.want)
	}
	body := observedRun(t, map[string]string{"GITHUB_TOKEN": fakeSecret, "DB_URL": urlSecret, "KEY": crlfSecret}, nil, changesJSON(t, issues...))
	for _, c := range cases {
		if strings.Contains(body, c.gone) {
			t.Errorf("지적 %q: 본문에 %q가 남음", c.issue, c.gone)
		}
	}
	if block := "\n```\n" + strings.Join(want, "\n") + "\n```"; !strings.Contains(body, block) {
		t.Errorf("본문에 다듬은 지적의 코드 블록이 없음. 기대:%s\n본문:\n%s", block, body)
	}
}

// 지문도 모델이 짓는다. 지문 자리에 든 비밀값도 가린다.
func TestRun_ObservedKeyIsRedactedInBody(t *testing.T) {
	t.Parallel()
	const secret = "abcd1234-ef56"
	body := observedRun(t, map[string]string{"TOKEN": secret}, []string{`{"keys":["` + secret + `"]}`}, changesJSON(t, "보안: 경로 검사 빠짐"))
	if strings.Contains(body, secret) || !strings.Contains(body, "- [***] 보안: 경로 검사 빠짐") {
		t.Errorf("본문 = %s", body)
	}
}

// 본문에는 마지막 시도의 두 번째 리뷰가 낸 지적만, 같은 글은 한 번만 남는다.
func TestRun_ObservedIssuesOfLastAttemptOnce(t *testing.T) {
	t.Parallel()
	const a, b, other = "보안: 경로 검사 빠짐", "보안: 권한 확인 빠짐", "오류를 삼킴"
	for name, c := range map[string]struct {
		reviews []string
		keys    []string
		counts  map[string]int
	}{
		"두 시도에 같은 지적":   {[]string{changesJSON(t, a, other), changesJSON(t, a)}, nil, map[string]int{a: 1, "관찰 기간": 1}},
		"고친 지적":         {[]string{changesJSON(t, a, other), changesJSON(t, b)}, nil, map[string]int{a: 0, b: 1}},
		"마지막 시도는 승인":    {[]string{changesJSON(t, a, other), approveJSON}, nil, map[string]int{a: 0, "관찰 기간": 0}},
		"한 답에 같은 지적":    {[]string{changesJSON(t, a, b, a+" ")}, nil, map[string]int{a: 1, b: 1}},
		"같은 지적에 지문만 다름": {[]string{changesJSON(t, a, a)}, []string{`{"keys":["path-check","path-escape"]}`}, map[string]int{a: 1, "[path-check]": 1}},
	} {
		body := observedRun(t, nil, c.keys, c.reviews...)
		for text, want := range c.counts {
			if got := strings.Count(body, text); got != want {
				t.Errorf("%s: 본문에 %q가 %d번, 기대 %d번:\n%s", name, text, got, want, body)
			}
		}
	}
}
