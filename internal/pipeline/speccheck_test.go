package pipeline

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/agent"
	"software-factory/internal/core"
	"software-factory/internal/journal"
)

const readyAnswer = `{"ready": true, "questions": []}`

// checker는 정해 둔 답을 돌려주는 명세 검사 세션이다. 부른 횟수를 n에 센다.
func checker(n *int, answer string) core.Agent {
	return core.AgentFunc(func(context.Context, string, string) (string, error) {
		*n++
		return answer, nil
	})
}

// forbidden은 부르면 테스트가 실패하는 구현 에이전트다.
func forbidden(t *testing.T) core.Agent {
	return core.AgentFunc(func(context.Context, string, string) (string, error) {
		t.Error("구현 에이전트를 불렀음")
		return "", nil
	})
}

// commit은 대상 레포에 파일 하나를 올린다.
func commit(t *testing.T, origin, name, content string) {
	t.Helper()
	if err := os.WriteFile(filepath.Join(origin, name), []byte(content), 0o644); err != nil {
		t.Fatal(err)
	}
	git(t, origin, "add", "-A")
	git(t, origin, "commit", "--quiet", "-m", name)
}

func noCriteria(id string) core.Task {
	task := ready(id)
	task.Body = "설명만 있음"
	return task
}

func causes(t *testing.T, d Deps) []journal.CauseStat {
	t.Helper()
	st, err := d.Journal.Stats(d.Now().AddDate(0, 0, -1))
	if err != nil {
		t.Fatal(err)
	}
	return st.Causes
}

func TestSpecCheck_MissingCriteriaBlocksBeforeImplement(t *testing.T) {
	t.Parallel()
	d, f := setup(t, noCriteria("T-1"))
	calls := 0
	d.SpecChecker = checker(&calls, readyAnswer)
	d.Agent = forbidden(t)
	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeBlocked || res.Attempts != 0 || calls != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v, 검사 %d회", res, err, calls)
	}
	comments := strings.Join(f.tracker.comments["T-1"], "\n")
	for _, want := range []string{"질문", "ready로 되돌려 주세요", "- 설명에 `## 완료 조건` 절이 없습니다."} {
		if !strings.Contains(comments, want) {
			t.Errorf("코멘트에 %q가 없음:\n%s", want, comments)
		}
	}
	if got := causes(t, d); !slices.Equal(got, []journal.CauseStat{{Cause: core.CauseQuestion, Runs: 1}}) {
		t.Errorf("원인 = %+v", got)
	}
	if got := f.tracker.tasks["T-1"].Status; got != core.StatusInProgress {
		t.Errorf("상태 = %s", got)
	}
	noPush(t, f)
}

// 대상 레포의 required_sections도 같은 관문이다.
func TestSpecCheck_MissingRequiredSectionBlocks(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commit(t, f.origin, ".factory.yaml", "verify:\n  - \"true\"\nrequired_sections: [검증]\n")
	calls := 0
	d.SpecChecker = checker(&calls, readyAnswer)
	d.Agent = forbidden(t)
	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeBlocked || !strings.Contains(res.Detail, "`## 검증` 절이 없습니다") {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
}

func TestSpecCheck_QuestionsBlockBeforeImplement(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commit(t, f.origin, ".factory.yaml", "setup:\n  - \"true\"\nverify:\n  - \"true\"\n")
	db := withJournalFile(t, &d)
	calls := 0
	// ready가 true여도 질문이 있으면 질문이 있는 것이다
	d.SpecChecker = checker(&calls, `{"result":"{\"ready\":true,\"questions\":[\"어느 파일인가요?\",\" \",\"줄 끝은?\"]}","total_cost_usd":0.02,"num_turns":2}`)
	d.Agent = forbidden(t)
	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeBlocked || !strings.HasSuffix(res.Detail, "- 어느 파일인가요?\n- 줄 끝은?") {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	var attempt, ok, cost int
	var detail string
	if err := db.QueryRow(`SELECT attempt, ok, detail, cost_micros FROM steps WHERE name = ?`, journal.StepSpecCheck).Scan(&attempt, &ok, &detail, &cost); err != nil {
		t.Fatal(err)
	}
	if attempt != 0 || ok != 0 || detail != "어느 파일인가요?\n- 줄 끝은?" || cost != 20000 {
		t.Errorf("단계 = %d %d %q %d", attempt, ok, detail, cost)
	}
	var setups int
	if err := db.QueryRow(`SELECT COUNT(*) FROM steps WHERE name = ?`, journal.StepSetup).Scan(&setups); err != nil || setups != 0 {
		t.Errorf("검사가 멈췄는데 준비 명령을 돌렸음: %d, %v", setups, err)
	}
	if total, err := d.Journal.RunCost(1); err != nil || total != 20000 {
		t.Errorf("실행 비용 = %d, %v", total, err)
	}
	noPush(t, f)
}

func TestSpecCheck_UnreadableAnswerFails(t *testing.T) {
	t.Parallel()
	for name, answer := range map[string]string{
		"JSON 없음":     "빈칸이 없어 보입니다",
		"ready 없음":    `{"questions":[]}`,
		"질문 없는 false": `{"ready":false,"questions":["  "]}`,
	} {
		d, f := setup(t, ready("T-1"))
		calls := 0
		d.SpecChecker = checker(&calls, answer)
		d.Agent = forbidden(t)
		res, err := Run(context.Background(), d, "T-1")
		if err == nil || res.Outcome != core.OutcomeFailed {
			t.Errorf("%s: 결과 = %+v, 오류 = %v", name, res, err)
		}
		if got := causes(t, d); !slices.Equal(got, []journal.CauseStat{{Cause: core.CauseAgentError, Runs: 1}}) {
			t.Errorf("%s: 원인 = %+v", name, got)
		}
		noPush(t, f)
	}
}

// 명령 실패는 failed지만, 완료 조건 관문에 걸린 일감은 그 질문으로 멈춘다. 사용량 한도는 어느 쪽이든 interrupted다.
func TestSpecCheck_CommandFailure(t *testing.T) {
	t.Parallel()
	for name, c := range map[string]struct {
		task    core.Task
		err     error
		outcome string
		wantErr bool
	}{
		"명령 실패":          {ready("T-1"), errors.New("boom"), core.OutcomeFailed, true},
		"완료 조건 없이 명령 실패": {noCriteria("T-1"), errors.New("boom"), core.OutcomeBlocked, false},
		"사용량 한도":         {noCriteria("T-1"), agent.ErrUsageLimit, core.OutcomeInterrupted, true},
		"에이전트 상한":        {noCriteria("T-1"), &agent.BudgetError{Subtype: agent.SubtypeMaxBudget}, core.OutcomeEscalated, false},
	} {
		d, f := setup(t, c.task)
		d.SpecChecker = core.AgentFunc(func(context.Context, string, string) (string, error) { return "", c.err })
		d.Agent = forbidden(t)
		res, err := Run(context.Background(), d, "T-1")
		if res.Outcome != c.outcome || (err != nil) != c.wantErr {
			t.Errorf("%s: 결과 = %+v, 오류 = %v", name, res, err)
		}
		noPush(t, f)
	}
}

func TestSpecCheck_EditsDoNotReachTree(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	var spec, tree string
	d.SpecChecker = core.AgentFunc(func(_ context.Context, dir, _ string) (string, error) {
		spec = dir
		if _, err := os.Stat(filepath.Join(dir, ".factory.yaml")); err != nil {
			t.Errorf("base의 파일이 없음: %v", err)
		}
		if _, err := os.Stat(filepath.Join(dir, ".git")); !os.IsNotExist(err) {
			t.Errorf(".git이 있음: %v", err)
		}
		return readyAnswer, os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok\n"), 0o644)
	})
	d.Agent = core.AgentFunc(func(_ context.Context, dir, _ string) (string, error) {
		tree = dir
		if _, err := os.Stat(filepath.Join(dir, "hello.txt")); !os.IsNotExist(err) {
			t.Errorf("검사 세션이 쓴 파일이 구현 폴더에 있음: %v", err)
		}
		return "", nil
	})
	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeNoChange || spec == "" || spec == tree {
		t.Fatalf("결과 = %+v, 오류 = %v, 검사 폴더 %q, 구현 폴더 %q", res, err, spec, tree)
	}
	if _, err := os.Stat(spec); !os.IsNotExist(err) {
		t.Errorf("검사 폴더가 남음: %v", err)
	}
	noPush(t, f)
}

func TestSpecCheck_StopsAskingAfterTwoBlocks(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	calls := 0
	d.SpecChecker = checker(&calls, `{"ready":false,"questions":["또 질문"]}`)
	d.Agent = writer(f, "ok\n")
	for i, want := range []string{core.OutcomeBlocked, core.OutcomeBlocked, core.OutcomePublished} {
		f.tracker.tasks["T-1"].Status = core.StatusReady
		res, err := Run(context.Background(), d, "T-1")
		if err != nil || res.Outcome != want {
			t.Fatalf("%d번째 결과 = %+v, 오류 = %v", i+1, res, err)
		}
	}
	if calls != specCheckMaxBlocks {
		t.Errorf("검사 %d회", calls)
	}
}

// 완료 조건이 없는 일감은 질문 횟수를 넘겨도 늘 멈춘다. 세션은 더 부르지 않는다.
func TestSpecCheck_MissingCriteriaAlwaysBlocks(t *testing.T) {
	t.Parallel()
	d, f := setup(t, noCriteria("T-1"))
	calls := 0
	d.SpecChecker = checker(&calls, readyAnswer)
	d.Agent = forbidden(t)
	for range 3 {
		f.tracker.tasks["T-1"].Status = core.StatusReady
		if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomeBlocked {
			t.Fatalf("결과 = %+v, 오류 = %v", res, err)
		}
	}
	if calls != specCheckMaxBlocks {
		t.Errorf("검사 %d회", calls)
	}
}

func TestSpecCheck_SkipsReworkAndCheckTasks(t *testing.T) {
	t.Parallel()
	task := ready("T-1")
	task.Title = checkTitlePrefix + "hello"
	d, f := setup(t, task)
	calls := 0
	d.SpecChecker = checker(&calls, `{"ready":false,"questions":["질문"]}`)
	d.Agent = writer(f, "ok\n", "ok\nmore\n")
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished || calls != 0 {
		t.Fatalf("점검 일감: 결과 = %+v, 오류 = %v, 검사 %d회", res, err, calls)
	}
	// 제목 머리가 없어도 재작업에는 돌지 않는다
	res, err := d.start(context.Background(), ready("T-1"), "- 사람: 고쳐 주세요", false, "")
	if err != nil || res.Outcome != core.OutcomePublished || calls != 0 {
		t.Fatalf("재작업: 결과 = %+v, 오류 = %v, 검사 %d회", res, err, calls)
	}
}

func TestParseSpecCheck(t *testing.T) {
	t.Parallel()
	got, err := ParseSpecCheck(`먼저 {"ready":true} 그리고 {"ready": false, "questions": ["1","2","3","4","5 {x}","6"]}`)
	if err != nil || got.Ready || !slices.Equal(got.Questions, []string{"1", "2", "3", "4", "5 {x}"}) {
		t.Errorf("%+v, %v", got, err)
	}
	got, err = ParseSpecCheck(`{"ready":true,"questions":[]}
{"note":"ready 없음"}`)
	if err == nil || got.Ready || len(got.Questions) != 0 {
		t.Errorf("마지막 객체에 ready가 없는데 앞의 것을 읽음: %+v, %v", got, err)
	}
}
