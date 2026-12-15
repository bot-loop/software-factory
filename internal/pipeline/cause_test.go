package pipeline

import (
	"context"
	"go/ast"
	"go/parser"
	"go/token"
	"maps"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"software-factory/internal/agent"
	"software-factory/internal/core"
)

// coreCauses는 core.go에 정해 둔 실행 원인(이름이 Cause로 시작하는 상수)의 값이다.
func coreCauses(t *testing.T) map[string]bool {
	t.Helper()
	file, err := parser.ParseFile(token.NewFileSet(), filepath.Join("..", "core", "core.go"), nil, 0)
	if err != nil {
		t.Fatal(err)
	}
	out := map[string]bool{}
	for _, decl := range file.Decls {
		gen, ok := decl.(*ast.GenDecl)
		if !ok || gen.Tok != token.CONST {
			continue
		}
		for _, spec := range gen.Specs {
			v := spec.(*ast.ValueSpec)
			for i, name := range v.Names {
				if lit, ok := v.Values[i].(*ast.BasicLit); ok && strings.HasPrefix(name.Name, "Cause") {
					value, err := strconv.Unquote(lit.Value)
					if err != nil {
						t.Fatal(err)
					}
					out[value] = true
				}
			}
		}
	}
	return out
}

// always는 부를 때마다 hello.txt에 content를 쓰는 에이전트다.
func always(content string) core.Agent {
	return core.AgentFunc(func(_ context.Context, dir, _ string) (string, error) {
		return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte(content), 0o644)
	})
}

// 멈춘 자리마다 정해 둔 원인이 저널에 남는다.
func TestRun_RecordsCause(t *testing.T) {
	t.Parallel()
	cases := []struct {
		name    string
		prepare func(t *testing.T, d *Deps, f *fakes)
		want    string
		fails   bool // Run이 오류를 돌려주는 원인
	}{
		{"보호 경로", func(t *testing.T, d *Deps, f *fakes) {
			d.Agent = core.AgentFunc(func(_ context.Context, dir, _ string) (string, error) {
				return "", os.WriteFile(filepath.Join(dir, "AGENTS.md"), []byte("x\n"), 0o644)
			})
		}, core.CauseProtected, false},
		{"변경 없음", func(t *testing.T, d *Deps, f *fakes) { d.Agent = writer(f, "") }, core.CauseNoChange, false},
		{"검증 소진", func(t *testing.T, d *Deps, f *fakes) { d.Agent = writer(f, "x", "y", "z") }, core.CauseVerifyExhausted, false},
		{"설정 없음", func(t *testing.T, d *Deps, f *fakes) {
			git(t, f.origin, "rm", "--quiet", ".factory.yaml")
			git(t, f.origin, "commit", "--quiet", "-m", "설정 삭제")
			d.Agent = writer(f, "ok\n")
		}, core.CauseConfig, false},
		{"에이전트 오류", func(t *testing.T, d *Deps, f *fakes) {
			d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) { return "", os.ErrPermission })
		}, core.CauseAgentError, true},
		{"변경 파일 수 상한", func(t *testing.T, d *Deps, f *fakes) {
			commitConfig(t, f.origin, "max_changed_files: 1\nverify:\n  - test -f hello.txt\n", "")
			d.Agent = filesAgent(f, map[string]string{"hello.txt": "ok\n", "a.txt": "a\n"})
		}, core.CauseTooLarge, false},
		{"테스트 없음 소진", func(t *testing.T, d *Deps, f *fakes) {
			commitConfig(t, f.origin, "require_tests_for:\n  - hello.txt\nverify:\n  - test -f hello.txt\n", "")
			d.Agent = writer(f, "ok\n", "ok ok\n", "ok ok ok\n")
		}, core.CauseTestsMissing, false},
		{"테스트 약화 소진", func(t *testing.T, d *Deps, f *fakes) {
			d.Agent = filesAgent(f, map[string]string{"hello.txt": "ok\n", "a_test.go": "package a\n\nfunc TestA(t *testing.T) { t.Skip() }\n"})
		}, core.CauseTestsWeakened, false},
		{"질문", func(t *testing.T, d *Deps, f *fakes) {
			d.AskQuestions = true
			d.Agent = asking(f, "FACTORY_QUESTION: 어느 쪽인가요?\n")
		}, core.CauseQuestion, false},
		{"준비 명령 실패", func(t *testing.T, d *Deps, f *fakes) {
			commitConfig(t, f.origin, "setup:\n  - \"false\"\nverify:\n  - test -f hello.txt\n", "")
			d.Agent = writer(f, "ok\n")
		}, core.CauseSetup, false},
		{"멈춤 표시", func(t *testing.T, d *Deps, f *fakes) {
			d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) { return BlockedMarker + " 모순", nil })
		}, core.CauseBlocked, false},
		{"범위 밖", func(t *testing.T, d *Deps, f *fakes) {
			f.tracker.tasks["T-1"].Body += "\n## 범위\n\n- 고쳐도 되는 경로: `docs/`\n"
			d.Agent = writer(f, "ok\n")
		}, core.CauseOutOfScope, false},
		{"리뷰 소진", func(t *testing.T, d *Deps, f *fakes) {
			d.Agent = always("ok\n")
			d.Reviewer = reviewerSays(`{"verdict":"request_changes","issues":["다시"]}`)
		}, core.CauseReviewExhausted, false},
		{"재현 소진", func(t *testing.T, d *Deps, f *fakes) {
			f.tracker.tasks["T-1"].Bug = true
			d.Agent = always("ok\n")
		}, core.CauseReproExhausted, false},
		{"의존성 갱신 소진", func(t *testing.T, d *Deps, f *fakes) {
			commitConfig(t, f.origin, "setup:\n  - \"! grep -q bad deps.txt 2>/dev/null\"\nrefresh_setup_on:\n  - deps.txt\nverify:\n  - grep -q ok hello.txt\n", "")
			d.Agent = core.AgentFunc(func(_ context.Context, dir, _ string) (string, error) {
				if err := os.WriteFile(filepath.Join(dir, "deps.txt"), []byte("bad\n"), 0o644); err != nil {
					return "", err
				}
				return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok\n"), 0o644)
			})
		}, core.CauseRefreshExhausted, false},
		{"시간 상한", func(t *testing.T, d *Deps, f *fakes) {
			d.MaxDuration = time.Second
			d.Agent = core.AgentFunc(func(ctx context.Context, _, _ string) (string, error) {
				<-ctx.Done()
				return "", ctx.Err()
			})
		}, core.CauseTimeout, false},
		{"리뷰 판정 못 읽음", func(t *testing.T, d *Deps, f *fakes) {
			d.Agent = writer(f, "ok\n")
			d.Reviewer = reviewerSays("판정 없음")
		}, core.CauseReviewUnreadable, true},
		{"사용량 한도", func(t *testing.T, d *Deps, f *fakes) {
			d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) {
				return "", &agent.LimitError{Line: "You've hit your session limit"}
			})
		}, core.CauseUsageLimit, true},
		{"push 거절", func(t *testing.T, d *Deps, f *fakes) {
			hook := filepath.Join(f.origin, ".git", "hooks", "pre-receive")
			if err := os.WriteFile(hook, []byte("#!/bin/sh\nexit 1\n"), 0o755); err != nil {
				t.Fatal(err)
			}
			d.Agent = writer(f, "ok\n")
		}, core.CauseError, true},
		{"비밀값", func(t *testing.T, d *Deps, f *fakes) {
			d.Secrets = map[string]string{"GITHUB_TOKEN": fakeSecret}
			d.Agent = writer(f, "ok\n"+fakeSecret+"\n")
		}, core.CauseSecretLeak, false},
		{"자기 상한", func(t *testing.T, d *Deps, f *fakes) {
			d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) {
				return "", &agent.BudgetError{Subtype: agent.SubtypeMaxTurns}
			})
		}, core.CauseBudget, false},
		{"base 깨짐", func(t *testing.T, d *Deps, f *fakes) {
			baselineRepo(t, f)
			d.Agent = writer(f, "ok\n")
		}, core.CauseBaseBroken, false},
	}
	seen := map[string]bool{}
	for _, c := range cases {
		seen[c.want] = true
	}
	if all := coreCauses(t); len(all) != 22 || !maps.Equal(seen, all) {
		t.Errorf("표가 본 원인 %v, core의 원인 %v", seen, all)
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			t.Parallel()
			d, f := setup(t, ready("T-1"))
			c.prepare(t, &d, f)
			if _, err := Run(context.Background(), d, "T-1"); (err != nil) != c.fails {
				t.Fatalf("오류 = %v", err)
			}
			st, err := d.Journal.Stats(time.Time{})
			if err != nil || len(st.Causes) != 1 || st.Causes[0].Cause != c.want {
				t.Errorf("원인 = %+v, 기대 %s, 오류 = %v", st.Causes, c.want, err)
			}
		})
	}
}

// 올라간 실행은 원인이 빈 값이라 원인 집계에 나오지 않는다.
func TestRun_PublishedHasNoCause(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if st, err := d.Journal.Stats(time.Time{}); err != nil || len(st.Causes) != 0 {
		t.Errorf("원인 = %+v, 오류 = %v", st.Causes, err)
	}
}
