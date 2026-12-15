package pipeline

import (
	"context"
	"database/sql"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
	"software-factory/internal/journal"
)

// attemptsAgent는 시도마다 정해 둔 파일들을 쓰는 에이전트다. 시도 수가 목록보다 많으면 마지막 것을 되풀이한다.
func attemptsAgent(f *fakes, attempts ...map[string]string) core.Agent {
	return core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		files := attempts[min(len(f.prompts), len(attempts)-1)]
		f.prompts = append(f.prompts, prompt)
		for name, body := range files {
			p := filepath.Join(dir, filepath.FromSlash(name))
			if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
				return "", err
			}
			if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
				return "", err
			}
		}
		return "", nil
	})
}

// stepResults는 저널에서 그 이름의 단계를 차례로 ok 값으로 돌려준다.
func stepResults(t *testing.T, db *sql.DB, name string) []bool {
	t.Helper()
	rows, err := db.Query(`SELECT ok FROM steps WHERE name = ? ORDER BY id`, name)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = rows.Close() }()
	var out []bool
	for rows.Next() {
		var ok bool
		if err := rows.Scan(&ok); err != nil {
			t.Fatal(err)
		}
		out = append(out, ok)
	}
	return out
}

const requireTestsConfig = "require_tests_for:\n  - app/\nverify:\n  - \"true\"\n"

func TestRun_RequireTestsAsksForTestsThenPublishes(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	db := costJournal(t, &d)
	commitConfig(t, f.origin, requireTestsConfig, "")
	d.Agent = attemptsAgent(f,
		map[string]string{"app/b.go": "package app\n"},
		map[string]string{"app/b.go": "package app\n", "app/b_test.go": "package app\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if !strings.Contains(f.prompts[1], "바뀐 테스트 파일이 없다") || !strings.Contains(f.prompts[1], "app/b.go") {
		t.Errorf("두 번째 지시에 테스트 요구가 없음:\n%s", f.prompts[1])
	}
	if got := stepResults(t, db, journal.StepRequireTests); len(got) != 2 || got[0] || !got[1] {
		t.Errorf("require_tests 단계 = %v, [false true]여야 함", got)
	}
	if got := stepResults(t, db, journal.StepVerify); len(got) != 1 {
		t.Errorf("검증 단계 = %v, 테스트가 없는 시도는 검증하지 않아야 함", got)
	}
}

func TestRun_RequireTestsExhaustedRecordsCause(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commitConfig(t, f.origin, requireTestsConfig, "")
	d.Agent = attemptsAgent(f, map[string]string{"app/b.go": "package app\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || res.Attempts != 3 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if !strings.Contains(res.Detail, "app/b.go") {
		t.Errorf("사유 = %q, 맞은 파일 이름이 있어야 함", res.Detail)
	}
	if st, err := d.Journal.Stats(time.Time{}); err != nil || len(st.Causes) != 1 || st.Causes[0].Cause != core.CauseTestsMissing {
		t.Errorf("원인 = %+v, 기대 %s, 오류 = %v", st.Causes, core.CauseTestsMissing, err)
	}
	noPush(t, f)
}

// 패턴에 맞는 파일이 없으면(문서만 바꿈) 테스트를 요구하지 않는다.
func TestRun_RequireTestsIgnoresFilesOutsidePatterns(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	db := costJournal(t, &d)
	commitConfig(t, f.origin, requireTestsConfig, "")
	d.Agent = attemptsAgent(f, map[string]string{"README.md": "고친 설명\n"})

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if got := stepResults(t, db, journal.StepRequireTests); len(got) != 1 || !got[0] {
		t.Errorf("require_tests 단계 = %v, [true]여야 함", got)
	}
}

// 키를 적지 않으면 지금처럼 테스트 없이 올라가고 단계도 남기지 않는다.
func TestRun_RequireTestsOffByDefault(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	db := costJournal(t, &d)
	commitConfig(t, f.origin, "verify:\n  - \"true\"\n", "")
	d.Agent = attemptsAgent(f, map[string]string{"app/b.go": "package app\n"})

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if got := stepResults(t, db, journal.StepRequireTests); len(got) != 0 {
		t.Errorf("require_tests 단계 = %v, 없어야 함", got)
	}
}

// 지운 테스트 파일은 바뀐 테스트 파일로 세지 않는다. 관계없는 테스트를 지우기만 해서는 관문을 지나지 못한다.
// 일감이 테스트 삭제를 허용해 삭제 판정을 건너뛴 경우에도 그렇다.
func TestRun_RequireTestsIgnoresDeletedTests(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	f.tracker.tasks["T-1"].Body += "\n- 테스트 삭제 허용\n"
	db := costJournal(t, &d)
	if err := os.MkdirAll(filepath.Join(f.origin, "other"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(f.origin, "other", "x_test.go"), []byte("package other\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	commitConfig(t, f.origin, requireTestsConfig, "")
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		if len(f.prompts) > 1 {
			return "", os.WriteFile(filepath.Join(dir, "app", "b_test.go"), []byte("package app\n"), 0o644)
		}
		if err := os.MkdirAll(filepath.Join(dir, "app"), 0o755); err != nil {
			return "", err
		}
		if err := os.WriteFile(filepath.Join(dir, "app", "b.go"), []byte("package app\n"), 0o644); err != nil {
			return "", err
		}
		return "", os.Remove(filepath.Join(dir, "other", "x_test.go"))
	})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if got := stepResults(t, db, journal.StepRequireTests); len(got) != 2 || got[0] || !got[1] {
		t.Errorf("require_tests 단계 = %v, [false true]여야 함", got)
	}
}

// require_tests_for의 폴더 이름, **, 하위 폴더 규칙이 실제로 테스트를 요구한다. 전에는 모두 테스트 없이 올라갔다.
func TestRun_RequireTestsPathShapes(t *testing.T) {
	t.Parallel()
	for _, c := range []struct {
		rule, file string
		asks       bool
	}{
		{"app/**/*.go", "app/x/y/z.go", true},
		{"app/**/*.go", "app/z.go", true},
		{"app/**", "app/x/z.go", true},
		{"app", "app/z.go", true},
		{"**/z.go", "app/x/z.go", true},
		{"app/*.go", "app/x/z.go", false}, // *는 한 단계만
	} {
		d, f := setup(t, ready("T-1"))
		commitConfig(t, f.origin, "require_tests_for:\n  - \""+c.rule+"\"\nverify:\n  - \"true\"\n", "")
		d.Agent = attemptsAgent(f, map[string]string{c.file: "package app\n"}, map[string]string{"app/z_test.go": "package app\n"})
		res, err := Run(context.Background(), d, "T-1")
		want := 1
		if c.asks {
			want = 2
		}
		if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != want {
			t.Errorf("규칙 %q 파일 %q: 결과 = %+v, 오류 = %v, 기대 시도 %d", c.rule, c.file, res, err, want)
		}
	}
}

// 준비 명령이 다시 쓴 잠금 파일은 require_tests_for에 맞아도 에이전트가 바꾼 코드로 세지 않는다.
// 둘째 시도에서는 그 파일이 이미 작업 폴더에 있어 바뀐 파일 목록에 들어온다.
func TestRun_RequireTestsSkipsLockFileRewrittenBySetup(t *testing.T) {
	t.Parallel()
	d, f, _ := depsRepo(t, "")
	commitConfig(t, f.origin, "setup:\n  - sh prepare.sh\nrefresh_setup_on:\n  - deps.txt\n  - deps.lock\nrequire_tests_for:\n  - deps.lock\nverify:\n  - grep -q locked-b deps.lock\n  - grep -q ok hello.txt\n", "deps/\n")
	d.Agent = depsAgent(f, [2]string{"a\nb\n", "no\n"}, [2]string{"a\nb\n", "ok\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
}

// require_tests 단계의 detail에는 테스트 없이 바뀐 파일이 남는다.
func TestRun_RequireTestsStepDetailListsFiles(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	db := costJournal(t, &d)
	commitConfig(t, f.origin, requireTestsConfig, "")
	d.Agent = attemptsAgent(f,
		map[string]string{"app/b.go": "package app\n", "app/c.go": "package app\n"},
		map[string]string{"app/b_test.go": "package app\n"})

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	rows, err := db.Query(`SELECT detail FROM steps WHERE name = ? ORDER BY id`, journal.StepRequireTests)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = rows.Close() }()
	var details []string
	for rows.Next() {
		var s string
		if err := rows.Scan(&s); err != nil {
			t.Fatal(err)
		}
		details = append(details, s)
	}
	if want := []string{"app/b.go, app/c.go", ""}; !slices.Equal(details, want) {
		t.Errorf("require_tests detail = %q, 기대 %q", details, want)
	}
}
