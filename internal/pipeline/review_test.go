package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
	"software-factory/internal/journal"
)

// 에이전트가 하위 폴더에 저장소를 만들고 그 설정에 명령을 적어 두어도, 이 컴퓨터의 git이 그 명령을 실행하면 안 된다.
// 대소문자를 가리지 않는 파일 시스템(macOS)에서는 ".GIT"도 저장소다.
func TestRun_NestedRepoPlantedByAgentDoesNotRunOnHost(t *testing.T) {
	t.Parallel()
	for _, name := range []string{".git", ".GIT"} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			d, f := setup(t, ready("T-1"))
			marker := filepath.Join(t.TempDir(), "ran")
			script := filepath.Join(t.TempDir(), "fsmonitor.sh")
			if err := os.WriteFile(script, []byte("#!/bin/sh\ntouch "+marker+"\n"), 0o755); err != nil {
				t.Fatal(err)
			}
			d.Agent = core.AgentFunc(func(_ context.Context, dir, _ string) (string, error) {
				f.prompts = append(f.prompts, "")
				if len(f.prompts) > 1 { // 두 번째 시도에서 검증을 통과시킨다
					return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok\n"), 0o644)
				}
				sub := filepath.Join(dir, "sub")
				if err := os.MkdirAll(sub, 0o755); err != nil {
					return "", err
				}
				git(t, sub, "init", "--quiet")
				git(t, sub, "commit", "--quiet", "--allow-empty", "-m", "x")
				git(t, sub, "config", "core.fsmonitor", script)
				if name != ".git" {
					if err := os.Rename(filepath.Join(sub, ".git"), filepath.Join(sub, name)); err != nil {
						return "", err
					}
				}
				return "", os.WriteFile(filepath.Join(sub, "a.txt"), []byte("a\n"), 0o644)
			})

			res, err := Run(context.Background(), d, "T-1")
			if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
				t.Fatalf("결과 = %+v, 오류 = %v", res, err)
			}
			if _, err := os.Stat(marker); err == nil {
				t.Error("에이전트가 만든 저장소의 설정에 적힌 명령이 이 컴퓨터에서 실행됨")
			}
			tree := git(t, f.origin, "ls-tree", "-r", "factory/T-1")
			if !strings.Contains(tree, "sub/a.txt") || strings.Contains(tree, "160000") || strings.Contains(strings.ToLower(tree), ".git/") {
				t.Errorf("하위 폴더가 평범한 파일로 올라가지 않음:\n%s", tree)
			}
		})
	}
}

func TestRun_RenamingProtectedFileAwayEscalates(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = core.AgentFunc(func(_ context.Context, dir, _ string) (string, error) {
		if err := os.Rename(filepath.Join(dir, ".factory.yaml"), filepath.Join(dir, "moved.yaml")); err != nil {
			return "", err
		}
		return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok\n"), 0o644)
	})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || !strings.Contains(res.Detail, ".factory.yaml") {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	noPush(t, f)
}

// 준비 명령 도중에 멈추면 "준비 명령 실패"로 닫지 않고 실행을 열어 둔다.
func TestRun_StoppedDuringSetupStaysOpen(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	// 시간 상한 대신 준비 명령이 시작했다는 표시를 보고 멈춘다. 부하로 clone이 느려도 멈추는 자리는 준비 명령 도중이다.
	marker := filepath.Join(t.TempDir(), "setup-started")
	cfg := "setup:\n  - touch " + marker + " && sleep 5\nverify:\n  - test -f hello.txt\n"
	if err := os.WriteFile(filepath.Join(f.origin, ".factory.yaml"), []byte(cfg), 0o644); err != nil {
		t.Fatal(err)
	}
	git(t, f.origin, "commit", "--quiet", "-am", "setup")
	d.Agent = writer(f, "ok\n")
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	go func() {
		for ctx.Err() == nil {
			if _, err := os.Stat(marker); err == nil {
				cancel()
				return
			}
			time.Sleep(5 * time.Millisecond)
		}
	}()

	res, err := Run(ctx, d, "T-1")
	if err == nil || res.Outcome != "" {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	open, jerr := d.Journal.Unfinished()
	if jerr != nil || len(open) != 1 {
		t.Errorf("열린 실행 = %v, 오류 = %v", open, jerr)
	}
	if len(f.tracker.comments["T-1"]) != 0 {
		t.Errorf("멈춘 실행에 코멘트를 남김: %v", f.tracker.comments["T-1"])
	}
}

// 멈춘 뒤에 구현 단계가 멈춤 결과(여기서는 요구사항 확인)를 돌려줘도 실행을 닫지 않고 열어 둔다.
// 설정 읽기 도중 멈춤이 설정 오류로 바뀌어 닫히던 것과 같은 자리다.
func TestRun_StoppedBeforeHaltStaysOpen(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	d.Agent = core.AgentFunc(func(context.Context, string, string) (string, error) {
		cancel()
		return BlockedMarker + " 사양이 모호함", nil
	})

	res, err := Run(ctx, d, "T-1")
	if err == nil || res.Outcome != "" {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if open, jerr := d.Journal.Unfinished(); jerr != nil || len(open) != 1 {
		t.Errorf("열린 실행 = %v, 오류 = %v", open, jerr)
	}
	if len(f.tracker.comments["T-1"]) != 0 || len(f.notified) != 0 {
		t.Errorf("멈춘 실행에 코멘트·알림을 남김: %v %v", f.tracker.comments["T-1"], f.notified)
	}
}

// 작업 브랜치가 원격에 이미 있으면(올린 직후 죽었거나 사람이 일감을 ready로 되돌림) 그 위에서 이어 가야 push가 거절되지 않는다.
func TestRun_ContinuesOnBranchAlreadyPushed(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	git(t, f.origin, "checkout", "--quiet", "-b", "factory/T-1")
	if err := os.WriteFile(filepath.Join(f.origin, "earlier.txt"), []byte("x\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	git(t, f.origin, "add", "-A")
	git(t, f.origin, "commit", "--quiet", "-m", "earlier")
	git(t, f.origin, "checkout", "--quiet", "main")
	d.Agent = writer(f, "ok\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if tree := git(t, f.origin, "ls-tree", "-r", "--name-only", "factory/T-1"); !strings.Contains(tree, "earlier.txt") || !strings.Contains(tree, "hello.txt") {
		t.Errorf("이전 커밋 위에 올라가지 않음:\n%s", tree)
	}
}

// 올린 뒤 단계에서 막혀 닫히지 않은 실행이 있으면, 그 실행이 다루던 수정 요청을 또 반영하지 않는다.
func TestRework_SkipsTaskWithUnfinishedRun(t *testing.T) {
	t.Parallel()
	task := ready("T-1")
	task.Status = core.StatusReview
	d, f := setup(t, task)
	f.feedback = []core.Feedback{{Author: "me", Body: "고쳐 주세요"}}
	run, err := d.Journal.Start("T-1", task.Title, false, d.Now())
	if err != nil {
		t.Fatal(err)
	}
	if err := d.Journal.Step(run, 1, journal.StepPush, true, "본문", d.Now(), d.Now()); err != nil {
		t.Fatal(err)
	}

	results, err := Rework(context.Background(), d)
	if err != nil || len(results) != 0 || len(f.asked) != 0 {
		t.Fatalf("결과 = %+v, 조회 = %v, 오류 = %v", results, f.asked, err)
	}
}

// 지난 시도의 검증 출력은 자료로 감싸서 다음 지시에 넣는다.
func TestRun_VerifyOutputIsFencedInNextPrompt(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "bad\n", "ok\n")

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if !strings.Contains(f.prompts[1], "<verify-") || !strings.Contains(f.prompts[1], "</verify-") {
		t.Errorf("검증 출력이 태그로 감싸이지 않음:\n%s", f.prompts[1])
	}
}

// commitConfig는 대상 레포의 설정과 .gitignore를 바꿔 커밋한다.
func commitConfig(t *testing.T, origin, cfg, ignore string) {
	t.Helper()
	for name, text := range map[string]string{".factory.yaml": cfg, ".gitignore": ignore} {
		if err := os.WriteFile(filepath.Join(origin, name), []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	git(t, origin, "add", "-A")
	git(t, origin, "commit", "--quiet", "-m", "config")
}

// 에이전트가 .gitignore에 걸리는 파일로 검증을 통과시키려 해도, 검증은 올릴 내용만 보고 판정한다.
func TestRun_IgnoredFilesFromAgentDoNotReachVerify(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commitConfig(t, f.origin, "verify:\n  - test -f build/passed\n", "build/\n")
	d.MaxAttempts = 1
	d.Agent = core.AgentFunc(func(_ context.Context, dir, _ string) (string, error) {
		if err := os.MkdirAll(filepath.Join(dir, "build"), 0o755); err != nil {
			return "", err
		}
		if err := os.WriteFile(filepath.Join(dir, "build", "passed"), nil, 0o644); err != nil {
			return "", err
		}
		return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok\n"), 0o644)
	})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	noPush(t, f)
}

// 준비 명령이 만든 것(의존성 등)은 git이 관리하지 않아도 검증에서 보인다. 에이전트가 그것을 바꿔도 준비 직후의 것이 쓰인다.
func TestRun_VerifySeesSetupArtifactsAsSetupLeftThem(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commitConfig(t, f.origin,
		"setup:\n  - mkdir -p deps && echo original > deps/lib\nverify:\n  - grep -q original deps/lib\n  - grep -q ok hello.txt\n", "deps/\n")
	d.Agent = core.AgentFunc(func(_ context.Context, dir, _ string) (string, error) {
		if err := os.WriteFile(filepath.Join(dir, "deps", "lib"), []byte("tampered\n"), 0o644); err != nil {
			return "", err
		}
		return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok\n"), 0o644)
	})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if tree := git(t, f.origin, "ls-tree", "-r", "--name-only", "factory/T-1"); strings.Contains(tree, "deps/") {
		t.Errorf("준비 명령이 만든 것이 올라감:\n%s", tree)
	}
}

// 에이전트가 지운 파일은 검증 폴더에도 없어야 한다.
func TestRun_FilesDeletedByAgentAreGoneInVerify(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	if err := os.WriteFile(filepath.Join(f.origin, "old.txt"), []byte("x\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	commitConfig(t, f.origin, "verify:\n  - test ! -e old.txt\n", "")
	d.Agent = core.AgentFunc(func(_ context.Context, dir, _ string) (string, error) {
		return "", os.Remove(filepath.Join(dir, "old.txt"))
	})

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
}
