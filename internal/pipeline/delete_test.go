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

func TestDeletes(t *testing.T) {
	t.Parallel()
	answer := "정리했습니다.\nFACTORY_DELETE: internal/x/old.go\n  FACTORY_DELETE:   a b.txt  \nFACTORY_DELETE:\n문장 안의 FACTORY_DELETE: x 는 세지 않음\n"
	if got, want := Deletes(answer), []string{"internal/x/old.go", "a b.txt", ""}; !slices.Equal(got, want) {
		t.Errorf("Deletes = %q, 기대 %q", got, want)
	}
	if got := Deletes("표시 없음"); got != nil {
		t.Errorf("Deletes = %q, nil이어야 함", got)
	}
}

func TestImplementPrompt_DeleteRule(t *testing.T) {
	t.Parallel()
	if p := ImplementPrompt(ready("T-1"), "", "", "", []string{"AGENTS.md"}, false); !strings.Contains(p, "`FACTORY_DELETE: <이 저장소 기준 상대 경로>`") {
		t.Errorf("구현 지시에 삭제 표시 규칙이 없음:\n%s", p)
	}
}

// commitFiles는 대상 레포의 base에 파일을 더한다.
func commitFiles(t *testing.T, f *fakes, names ...string) {
	t.Helper()
	for _, name := range names {
		path := filepath.Join(f.origin, name)
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte("old\n"), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	git(t, f.origin, "add", "-A")
	git(t, f.origin, "commit", "--quiet", "-m", "파일 추가")
}

const deletedOld = "A\thello.txt\nD\tinternal/x/old.go" // base 대비 올라간 변경: hello.txt 추가, old.go 삭제

func TestRun_DeleteMarkerRemovesFile(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commitFiles(t, f, "internal/x/old.go", "internal/x/keep.go")
	d.Agent = asking(f, "낡은 파일을 지웁니다.\nFACTORY_DELETE: internal/x/old.go\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if got := git(t, f.origin, "diff", "--name-status", "main", "factory/T-1"); got != deletedOld {
		t.Errorf("올라간 변경 = %q, 기대 %q", got, deletedOld)
	}
}

// 지우지 않는 줄은 그대로 두고 사유를 다음 시도의 지시에 넣는다. 같은 답의 지울 수 있는 줄은 지운다.
func TestRun_DeleteMarkerRefusedGoesToNextPrompt(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commitFiles(t, f, "internal/x/old.go", "internal/x/keep.go")
	outside := t.TempDir()
	victim := filepath.Join(outside, "victim")
	if err := os.WriteFile(victim, []byte("keep\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	answer := strings.Join([]string{
		"FACTORY_DELETE: " + victim,
		"FACTORY_DELETE: ../../victim",
		"FACTORY_DELETE: internal/x",
		"FACTORY_DELETE: out/victim",
		"FACTORY_DELETE: .git/config",
		"FACTORY_DELETE: internal/x/none.go",
		"FACTORY_DELETE: internal/x/old.go",
	}, "\n")
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		if len(f.prompts) > 1 { // 둘째 시도는 표시 없이 검증을 통과한다
			if err := os.Remove(filepath.Join(dir, "out")); err != nil {
				return "", err
			}
			return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok\n"), 0o644)
		}
		if err := os.Symlink(outside, filepath.Join(dir, "out")); err != nil {
			return "", err
		}
		return answer, os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("x\n"), 0o644)
	})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if strings.Contains(f.prompts[0], "지우지 않았다") {
		t.Errorf("첫 지시에 삭제 사유가 들어감:\n%s", f.prompts[0])
	}
	for _, want := range []string{
		"# 지난 시도에서 고칠 점", "검증 명령",
		"`" + victim + "`: 절대 경로",
		"`../../victim`: 작업 폴더를 벗어나는 경로",
		"`internal/x`: 디렉터리",
		"`out/victim`: 심볼릭 링크를 따라 작업 폴더 밖을 가리키는 경로",
		"`.git/config`: .git 아래",
		"`internal/x/none.go`: 없는 파일",
	} {
		if !strings.Contains(f.prompts[1], want) {
			t.Errorf("둘째 지시에 %q가 없음:\n%s", want, f.prompts[1])
		}
	}
	if strings.Contains(f.prompts[1], "`internal/x/old.go`:") {
		t.Errorf("지운 파일이 사유 목록에 들어감:\n%s", f.prompts[1])
	}
	if got, err := os.ReadFile(victim); err != nil || string(got) != "keep\n" {
		t.Errorf("작업 폴더 밖의 파일이 바뀜: %q, %v", got, err)
	}
	if got := git(t, f.origin, "diff", "--name-status", "main", "factory/T-1"); got != deletedOld {
		t.Errorf("올라간 변경 = %q, 기대 %q", got, deletedOld)
	}
}

// 지운 파일이 보호 경로면 다른 변경과 똑같이 멈춘다.
func TestRun_DeleteMarkerOnProtectedPathStops(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commitFiles(t, f, "AGENTS.md")
	d.Agent = asking(f, "FACTORY_DELETE: AGENTS.md\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || res.Attempts != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if st, err := d.Journal.Stats(time.Time{}); err != nil || len(st.Causes) != 1 || st.Causes[0].Cause != core.CauseProtected {
		t.Errorf("원인 = %+v, 기대 %s, 오류 = %v", st.Causes, core.CauseProtected, err)
	}
	if comments := strings.Join(f.tracker.comments["T-1"], "\n"); !strings.Contains(comments, "AGENTS.md") {
		t.Errorf("코멘트에 보호 경로가 없음:\n%s", comments)
	}
	noPush(t, f)
}

// 멈춤 표시가 함께 있으면 멈춤이 먼저다. 지워서 보호 경로로 멈추는 것이 아니라 blocked로 끝난다.
func TestRun_DeleteMarkerBlockedComesFirst(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	commitFiles(t, f, "AGENTS.md")
	d.Agent = asking(f, "FACTORY_DELETE: AGENTS.md\nFACTORY_BLOCKED: 완료 조건이 모순\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeBlocked {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if st, err := d.Journal.Stats(time.Time{}); err != nil || len(st.Causes) != 1 || st.Causes[0].Cause != core.CauseBlocked {
		t.Errorf("원인 = %+v, 기대 %s, 오류 = %v", st.Causes, core.CauseBlocked, err)
	}
	noPush(t, f)
}
