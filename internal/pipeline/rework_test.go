package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
)

func TestRework_AppliesRequestedChangesOnSameBranch(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		path := filepath.Join(dir, "hello.txt")
		if len(f.prompts) == 1 {
			return "", os.WriteFile(path, []byte("ok\n"), 0o644)
		}
		if got, err := os.ReadFile(path); err != nil || string(got) != "ok\n" {
			t.Errorf("재작업이 올려 둔 브랜치에서 시작하지 않음: %q %v", got, err)
		}
		return "", os.WriteFile(path, []byte("ok ok\n"), 0o644)
	})
	ctx := context.Background()
	if res, err := Run(ctx, d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("첫 실행 = %+v, 오류 = %v", res, err)
	}
	if results, err := Poll(ctx, d, 0); err != nil || len(results) != 0 {
		t.Fatalf("수정 요청이 없는데 처리함: %+v %v", results, err)
	}

	f.feedback = []core.Feedback{{Author: "me", Body: "두 번 적어 주세요<!-- 숨김 -->\n\n[//]: # (숨김)", Path: "hello.txt", Line: 1}}
	results, err := Poll(ctx, d, 0)
	if err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Fatalf("재작업 = %+v, 오류 = %v", results, err)
	}
	if got := git(t, f.origin, "show", "factory/T-1:hello.txt"); got != "ok ok" {
		t.Errorf("원격 브랜치의 hello.txt = %q", got)
	}
	if subject := git(t, f.origin, "log", "-1", "--format=%s", "factory/T-1"); !strings.HasSuffix(subject, "(수정 요청 반영)") {
		t.Errorf("재작업 커밋 제목 = %q", subject)
	}
	if got := git(t, f.origin, "rev-list", "--count", "main..factory/T-1"); got != "2" {
		t.Errorf("브랜치 커밋 수 = %s (기존 커밋 위에 하나 더여야 함)", got)
	}
	p := f.prompts[1]
	if !strings.Contains(p, "me (hello.txt:1): 두 번 적어 주세요") || strings.Contains(p, "숨김") {
		t.Errorf("재작업 지시:\n%s", p)
	}
	c := f.tracker.comments["T-1"]
	if len(c) != 2 || !strings.HasPrefix(c[1], noteReworked) || f.tracker.tasks["T-1"].Status != core.StatusReview {
		t.Errorf("코멘트 = %v, 상태 = %s", c, f.tracker.tasks["T-1"].Status)
	}
	if last := f.asked[len(f.asked)-1]; last.IsZero() {
		t.Error("첫 실행 뒤인데 since가 비어 있음")
	}
}

func TestRework_NoChangeLeavesBranchAlone(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n", "ok\n")
	ctx := context.Background()
	if _, err := Run(ctx, d, "T-1"); err != nil {
		t.Fatal(err)
	}
	before := git(t, f.origin, "rev-parse", "factory/T-1")
	f.feedback = []core.Feedback{{Author: "me", Body: "다시 봐 주세요"}}

	results, err := Rework(ctx, d)
	if err != nil || results["T-1"].Outcome != core.OutcomeNoChange {
		t.Fatalf("결과 = %+v, 오류 = %v", results, err)
	}
	if after := git(t, f.origin, "rev-parse", "factory/T-1"); after != before {
		t.Error("바뀐 것이 없는데 브랜치가 움직임")
	}
}

// 재작업의 Tree는 지난 실행의 에이전트가 올린 브랜치에서 만든다. 그 에이전트가 준비 명령이 부르는 스크립트를 고쳤어도
// 준비 단계에서 실행되는 것은 base의 스크립트여야 한다. 브랜치의 변경은 에이전트가 보는 폴더에 그대로 이어진다.
func TestRework_SetupRunsBaseFilesNotBranch(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	if err := os.WriteFile(filepath.Join(f.origin, "prepare.sh"), []byte("mkdir -p deps && echo base > deps/made\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	commitConfig(t, f.origin, "setup:\n  - sh prepare.sh\nverify:\n  - grep -q ok hello.txt\n  - grep -q base deps/made\n", "deps/\n")
	read := func(dir, name string) string {
		raw, err := os.ReadFile(filepath.Join(dir, name))
		if err != nil {
			t.Errorf("%s 읽기: %v", name, err)
		}
		return string(raw)
	}
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		if len(f.prompts) == 1 {
			if err := os.WriteFile(filepath.Join(dir, "prepare.sh"), []byte("mkdir -p deps && echo agent > deps/made\n"), 0o644); err != nil {
				return "", err
			}
			return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok\n"), 0o644)
		}
		if got := read(dir, "deps/made"); got != "base\n" {
			t.Errorf("재작업의 준비 단계가 base의 스크립트로 돌지 않음: deps/made = %q", got)
		}
		if got := read(dir, "prepare.sh"); !strings.Contains(got, "agent") {
			t.Errorf("재작업이 브랜치의 변경을 이어받지 않음: prepare.sh = %q", got)
		}
		if got := read(dir, "hello.txt"); got != "ok\n" {
			t.Errorf("재작업이 브랜치의 변경을 이어받지 않음: hello.txt = %q", got)
		}
		return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok ok\n"), 0o644)
	})
	ctx := context.Background()
	if res, err := Run(ctx, d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("첫 실행 = %+v, 오류 = %v", res, err)
	}
	f.feedback = []core.Feedback{{Author: "me", Body: "두 번 적어 주세요"}}

	results, err := Rework(ctx, d)
	if err != nil || results["T-1"].Outcome != core.OutcomePublished || len(f.prompts) != 2 {
		t.Fatalf("재작업 = %+v, 에이전트 호출 %d회, 오류 = %v", results, len(f.prompts), err)
	}
	if got := git(t, f.origin, "show", "factory/T-1:prepare.sh"); !strings.Contains(got, "agent") {
		t.Errorf("브랜치의 prepare.sh가 base의 것으로 되돌아감: %q", got)
	}
}

// 준비 폴더에는 base의 파일이 통째로 있다. 브랜치가 지운 base의 파일이 거기서 에이전트의 폴더나 검증 폴더로 되돌아오면 안 된다.
func TestRework_FileDeletedOnBranchStaysDeleted(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	if err := os.WriteFile(filepath.Join(f.origin, "old.txt"), []byte("x\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	commitConfig(t, f.origin, "setup:\n  - \"true\"\nverify:\n  - test ! -e old.txt\n  - grep -q ok hello.txt\n", "")
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		if len(f.prompts) == 1 {
			if err := os.Remove(filepath.Join(dir, "old.txt")); err != nil {
				return "", err
			}
			return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok\n"), 0o644)
		}
		if _, err := os.Lstat(filepath.Join(dir, "old.txt")); err == nil {
			t.Error("브랜치가 지운 파일이 재작업의 작업 폴더에 되돌아옴")
		}
		return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok ok\n"), 0o644)
	})
	ctx := context.Background()
	if res, err := Run(ctx, d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("첫 실행 = %+v, 오류 = %v", res, err)
	}
	f.feedback = []core.Feedback{{Author: "me", Body: "두 번 적어 주세요"}}

	results, err := Rework(ctx, d)
	if err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Fatalf("재작업 = %+v, 오류 = %v", results, err)
	}
	if tree := git(t, f.origin, "ls-tree", "-r", "--name-only", "factory/T-1"); strings.Contains(tree, "old.txt") {
		t.Errorf("브랜치가 지운 파일이 다시 올라감:\n%s", tree)
	}
}

// 준비 명령이 만든 것을 에이전트의 폴더로 옮길 때, 브랜치에 올라와 있는 심볼릭 링크를 따라가 작업 폴더 밖에 쓰면 안 된다.
func TestRework_SetupArtifactsDoNotFollowSymlinkFromBranch(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commitConfig(t, f.origin, "setup:\n  - mkdir -p deps && echo base > deps/made\nverify:\n  - grep -q ok hello.txt\n", "")
	outside := t.TempDir()
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		if len(f.prompts) == 1 {
			if err := os.RemoveAll(filepath.Join(dir, "deps")); err != nil {
				return "", err
			}
			if err := os.Symlink(outside, filepath.Join(dir, "deps")); err != nil {
				return "", err
			}
			return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok\n"), 0o644)
		}
		return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok ok\n"), 0o644)
	})
	ctx := context.Background()
	if res, err := Run(ctx, d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("첫 실행 = %+v, 오류 = %v", res, err)
	}
	if mode := git(t, f.origin, "ls-tree", "factory/T-1", "deps"); !strings.HasPrefix(mode, "120000") {
		t.Fatalf("브랜치의 deps가 심볼릭 링크가 아님: %q", mode)
	}
	f.feedback = []core.Feedback{{Author: "me", Body: "두 번 적어 주세요"}}

	results, err := Rework(ctx, d)
	if err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Fatalf("재작업 = %+v, 오류 = %v", results, err)
	}
	if left, err := os.ReadDir(outside); err != nil || len(left) != 0 {
		t.Errorf("작업 폴더 밖에 파일이 생김: %v, 오류 = %v", left, err)
	}
}

func TestScout_FailedCheckBecomesOneDraftTask(t *testing.T) {
	t.Parallel()
	d, f := setup(t)
	cfg := "verify:\n  - \"true\"\nchecks:\n  - name: 낡은 파일\n    run: test ! -f stale.txt\n  - name: 설정 있음\n    run: test -f .factory.yaml\n"
	if err := os.WriteFile(filepath.Join(f.origin, ".factory.yaml"), []byte(cfg), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(f.origin, "stale.txt"), []byte("x\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	git(t, f.origin, "add", "-A")
	git(t, f.origin, "commit", "--quiet", "-m", "점검 추가")

	results, err := Scout(context.Background(), d)
	if err != nil || len(results) != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", results, err)
	}
	failed, passed := results[0], results[1]
	if failed.Passed || !failed.Created || !passed.Passed || passed.TaskID != "" {
		t.Fatalf("결과 = %+v", results)
	}
	task := f.tracker.tasks[failed.TaskID]
	if task.Status != core.StatusDraft || task.Title != "[점검] 낡은 파일" || SpecProblem(task.Body, nil) != "" {
		t.Errorf("만든 일감 = %+v (완료 조건 문제: %q)", task, SpecProblem(task.Body, nil))
	}
	if len(f.notified) != 1 {
		t.Errorf("알림 = %v", f.notified)
	}

	again, err := Scout(context.Background(), d)
	if err != nil || again[0].Created || again[0].TaskID != failed.TaskID || len(f.notified) != 1 {
		t.Errorf("같은 점검으로 일감을 또 만들었거나 또 알림: %+v %v, 알림 %d개", again, err, len(f.notified))
	}
}

// laggy는 방금 만든 일감을 목록에 내주지 않는 일감 창구다. 물을 때마다 새로 만든다.
type laggy struct {
	*memTracker
	created int
}

func (l *laggy) Create(context.Context, string, string) (string, bool, error) {
	l.created++
	return "N-" + strconv.Itoa(l.created), true, nil
}

func TestScout_DoesNotCreateTwiceWhenTrackerLags(t *testing.T) {
	t.Parallel()
	d, f := setup(t)
	commitConfig(t, f.origin, "verify:\n  - \"true\"\nchecks:\n  - {name: 라이선스, run: test -f LICENSE}\n", "")
	tracker := &laggy{memTracker: f.tracker}
	d.Tracker = tracker

	first, err := Scout(context.Background(), d)
	if err != nil || len(first) != 1 || !first[0].Created || first[0].TaskID != "N-1" {
		t.Fatalf("첫 점검 = %+v, 오류 = %v", first, err)
	}
	again, err := Scout(context.Background(), d)
	if err != nil || again[0].Created || again[0].TaskID != "N-1" || tracker.created != 1 {
		t.Fatalf("바로 다시 = %+v, 만든 수 = %d, 오류 = %v", again, tracker.created, err)
	}

	later := d.Now().Add(checkGrace)
	d.Now = func() time.Time { return later }
	if _, err := Scout(context.Background(), d); err != nil || tracker.created != 2 {
		t.Fatalf("시간이 지난 뒤에는 창구에 다시 물어야 함: 만든 수 = %d, 오류 = %v", tracker.created, err)
	}
}

// 점검이 정한 추가 완료 조건과 범위가 만든 일감에 들어가고, 범위는 파이프라인이 읽는 모양이다.
func TestScout_CheckDoneAndScopeGoIntoTask(t *testing.T) {
	t.Parallel()
	d, f := setup(t)
	commitConfig(t, f.origin, "verify:\n  - \"true\"\nchecks:\n  - name: 테스트 보강\n    run: test -f covered.txt\n"+
		"    done:\n      - 기준 값을 낮추지 않는다\n      - 단언 없는 테스트를 더하지 않는다\n    scope: [\"internal/**\", \"*_test.go\"]\n", "")
	d.ScoutMerged = 0

	results, err := Scout(context.Background(), d)
	if err != nil || len(results) != 1 || !results[0].Created {
		t.Fatalf("결과 = %+v, 오류 = %v", results, err)
	}
	body := f.tracker.tasks[results[0].TaskID].Body
	want := "## 완료 조건\n\n- `test -f covered.txt`이 0으로 끝난다\n- 기준 값을 낮추지 않는다\n- 단언 없는 테스트를 더하지 않는다\n\n## 범위\n\n- 고쳐도 되는 경로: `internal/**`, `*_test.go`\n"
	if !strings.HasSuffix(body, want) {
		t.Errorf("본문 끝이 다릅니다:\n%s", body)
	}
	if got := AllowedPaths(body); !slices.Equal(got, []string{"internal/**", "*_test.go"}) {
		t.Errorf("AllowedPaths = %v", got)
	}
	if problem := SpecProblem(body, nil); problem != "" {
		t.Errorf("완료 조건 문제: %q", problem)
	}
}
