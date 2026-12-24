package pipeline

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"
	"testing"
	"time"
	"unicode/utf8"

	"software-factory/internal/core"
	"software-factory/internal/journal"
)

// cutLeft는 가리지 않고 자르면 남는 비밀값의 끝 바이트 수다.
const cutLeft = 8

// cutOutput은 끝 n바이트만 남기면 비밀값의 중간에서 잘리는 글이다.
func cutOutput(n int) string { return fakeSecret + strings.Repeat("x", n-cutLeft) }

// checkNoPart는 글마다 값의 조각이 없는지 본다.
func checkNoPart(t *testing.T, where string, texts ...string) {
	t.Helper()
	part := fakeSecret[len(fakeSecret)-cutLeft:]
	for _, s := range texts {
		if strings.Contains(s, part) {
			t.Errorf("%s에 값의 조각 %q가 남음", where, part)
		}
	}
}

// 준비, 기준선, 의존성 다시 받기, 검증의 출력을 자르는 자리가 값의 중간이어도
// 사유, 코멘트, 알림, 실행 기록, 저널, 다음 지시에 값의 뒷부분이 남지 않는다.
func TestRun_RedactsSecretCutByTail(t *testing.T) {
	t.Parallel()
	const fail = "cat msg; exit 1"
	cases := []struct {
		name, cfg string
		cause     string
		prompts   int // 에이전트를 부른 횟수. 둘이면 두 번째 지시에 첫 실패의 출력이 들어 있다
	}{
		{"준비", "setup:\n  - " + fail + "\nverify:\n  - \"true\"\n", core.CauseSetup, 0},
		{"기준선", "verify:\n  - " + fail + "\nverify_baseline: true\n", core.CauseBaseBroken, 0},
		{"의존성 다시 받기", "setup:\n  - if grep -q b deps.txt; then " + fail + "; fi\nrefresh_setup_on:\n  - deps.txt\nverify:\n  - \"true\"\n", core.CauseRefreshExhausted, 2},
		{"검증", "verify:\n  - " + fail + "\n", core.CauseVerifyExhausted, 2},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			t.Parallel()
			d, f := setup(t, ready("T-1"))
			db := costJournal(t, &d)
			commitTree(t, f.origin, map[string]string{".factory.yaml": c.cfg, "deps.txt": "a\n", "msg": cutOutput(outputTail)})
			d.Secrets = map[string]string{"GITHUB_TOKEN": fakeSecret}
			d.MaxAttempts = 2
			d.Agent = depsAgent(f, [2]string{"a\nb\n", "ok\n"})

			res, err := Run(context.Background(), d, "T-1")
			if err != nil || res.Outcome != core.OutcomeEscalated || len(f.prompts) != c.prompts {
				t.Fatalf("결과 = %+v, 오류 = %v, 에이전트 호출 %d회", res, err, len(f.prompts))
			}
			if got := causes(t, d); len(got) != 1 || got[0].Cause != c.cause {
				t.Fatalf("원인 = %+v", got)
			}
			var saved string
			if err := db.QueryRow(`SELECT detail FROM runs`).Scan(&saved); err != nil {
				t.Fatal(err)
			}
			masked := redacted + strings.Repeat("x", outputTail-cutLeft)
			shown := append([]string{res.Detail, saved}, f.tracker.comments["T-1"]...)
			if len(f.prompts) > 0 {
				shown = append(shown, f.prompts[1])
			}
			for _, s := range shown {
				if !strings.Contains(s, masked) {
					t.Errorf("가린 출력이 없음: %q", s)
				}
			}
			checkNoPart(t, "사유, 저널, 코멘트, 지시", shown...)
			checkNoPart(t, "알림", f.notified...)
			for _, r := range f.records {
				checkNoPart(t, "실행 기록", r.Notes...)
			}
		})
	}
}

// 통과한 검증 출력을 두 리뷰어의 지시에 넣을 때도 자르기 전에 가린다.
func TestRun_RedactsSecretCutByTailInReviewPrompt(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commitTree(t, f.origin, map[string]string{".factory.yaml": "verify:\n  - cat msg\n", "msg": cutOutput(outputTail)})
	d.Secrets = map[string]string{"GITHUB_TOKEN": fakeSecret}
	d.Agent = writer(f, "ok\n")
	var asked []string
	reviewer := core.AgentFunc(func(_ context.Context, _, prompt string) (string, error) {
		asked = append(asked, prompt)
		return `{"verdict":"approve","issues":[]}`, nil
	})
	d.Reviewer, d.SecondReviewer = reviewer, reviewer

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || len(asked) != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v, 리뷰 %d회", res, err, len(asked))
	}
	for _, p := range asked {
		if !strings.Contains(p, redacted+strings.Repeat("x", outputTail-cutLeft)) {
			t.Errorf("리뷰 지시에 가린 출력이 없음:\n%s", p)
		}
	}
	checkNoPart(t, "리뷰 지시", asked...)
}

// 이어 가기가 오류로 끝난 사유는 알림에서 자르기 전에, 알린 사유 기록에는 적기 전에 가린다.
func TestResume_RedactsSecretCutByTailInNotice(t *testing.T) {
	t.Parallel()
	const noticeTail = 1000 // notifyOnce가 남기는 바이트 수
	task := ready("T-1")
	task.Status = core.StatusInProgress
	d, f := setup(t, task)
	seen := memReporter{}
	d.Reported = seen
	d.Secrets = map[string]string{"GITHUB_TOKEN": fakeSecret}
	d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) {
		return "", errors.New(cutOutput(noticeTail))
	})
	old, err := d.Journal.Start("T-1", task.Title, false, d.Now())
	if err != nil {
		t.Fatal(err)
	}
	if err := d.Journal.Step(old, 1, journal.StepAgent, true, "", d.Now(), d.Now()); err != nil {
		t.Fatal(err)
	}

	results, err := Resume(context.Background(), d)
	if err != nil || results["T-1"].Outcome != core.OutcomeFailed {
		t.Fatalf("결과 = %+v, 오류 = %v", results, err)
	}
	if !strings.HasPrefix(seen["T-1"], "이어 가기 실패: ") || !strings.Contains(seen["T-1"], redacted+"xx") {
		t.Errorf("알린 사유 기록 = %q", seen["T-1"])
	}
	checkNoPart(t, "알린 사유 기록", seen["T-1"])
	if len(f.notified) != 2 { // 실행을 닫은 알림과 이어 가기 실패 알림
		t.Fatalf("알림 = %q", f.notified)
	}
	for _, msg := range f.notified {
		if !strings.Contains(msg, redacted+strings.Repeat("x", noticeTail-cutLeft)) {
			t.Errorf("알림에 가린 사유가 없음: %q", msg)
		}
	}
	checkNoPart(t, "알림", f.notified...)
}

// 사람의 수정 요청과 리뷰 지적을 실행 기록 메모로 남길 때 2000자 경계가 값의 중간이어도 값의 앞부분이 남지 않는다.
// 여러 줄인 값은 메모의 줄로 나누어 들여 쓰면 찾을 수 없으므로 나누기 전에 가려야 한다.
func TestRecord_RedactsSecretCutByNoteLimit(t *testing.T) {
	t.Parallel()
	const inNote = 18 // 가리지 않고 자르면 메모에 남는 값의 앞 글자 수
	ctx := context.Background()
	sources := []struct {
		name, head string
		run        func(t *testing.T, text string, d Deps, f *fakes) // text가 메모에 들어가는 실행 하나를 끝까지 돌린다
	}{
		{"수정 요청", "사람의 수정 요청:\n  - me: ", func(t *testing.T, text string, d Deps, f *fakes) {
			if res, err := Run(ctx, d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
				t.Fatalf("첫 실행 = %+v, 오류 = %v", res, err)
			}
			f.records = nil
			f.feedback = []core.Feedback{{Author: "me", Body: text}}
			if results, err := Rework(ctx, d); err != nil || results["T-1"].Outcome != core.OutcomePublished {
				t.Fatalf("재작업 = %+v, 오류 = %v", results, err)
			}
		}},
		{"리뷰 지적", "시도 1 리뷰 지적:\n  - ", func(t *testing.T, text string, d Deps, f *fakes) {
			d.Reviewer = reviewerSays(changesJSON(t, text), approveJSON)
			if res, err := Run(ctx, d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
				t.Fatalf("결과 = %+v, 오류 = %v", res, err)
			}
		}},
		{"관찰 중인 보안 지적", "시도 1 리뷰 지적:\n  - 보안: ", func(t *testing.T, text string, d Deps, f *fakes) {
			d.Reviewer = reviewerSays(approveJSON)
			d.SecondReviewer = reviewerSays(changesJSON(t, "보안: "+text))
			d.SecondObserveUntil = d.Now().Add(time.Hour)
			if res, err := Run(ctx, d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
				t.Fatalf("결과 = %+v, 오류 = %v", res, err)
			}
		}},
	}
	for _, src := range sources {
		for name, secret := range map[string]string{"한 줄": fakeSecret, "여러 줄": "fake-line-1\nfake-line-2"} {
			t.Run(src.name+"/"+name, func(t *testing.T) {
				t.Parallel()
				d, f := setup(t, ready("T-1"))
				d.Secrets = map[string]string{"GITHUB_TOKEN": secret}
				d.Agent = writer(f, "ok\n", "ok ok\n")
				pad := strings.Repeat("가", noteMaxRunes-inNote-utf8.RuneCountInString(src.head))
				src.run(t, pad+secret+strings.Repeat("x", inNote), d, f)

				want := src.head + pad + redacted + strings.Repeat("x", inNote-len(redacted)) + "…"
				if len(f.records) != 1 || !slices.Equal(f.records[0].Notes, []string{want}) {
					t.Fatalf("실행 기록이 가린 메모와 다름: %s", strings.ReplaceAll(fmt.Sprintf("%+v", f.records), pad, "(채움)"))
				}
			})
		}
	}
}
