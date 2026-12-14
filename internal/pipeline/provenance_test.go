package pipeline

import (
	"context"
	"crypto/sha256"
	"database/sql"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"software-factory/internal/core"
	"software-factory/internal/journal"
)

// withJournalFile은 경로를 아는 저널로 바꿔 끼우고 같은 파일을 읽는 연결을 돌려준다.
func withJournalFile(t *testing.T, d *Deps) *sql.DB {
	t.Helper()
	path := filepath.Join(t.TempDir(), "journal.db")
	j, err := journal.Open(path)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = j.Close() })
	d.Journal = j
	db, err := sql.Open("sqlite", path)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = db.Close() })
	return db
}

// 에이전트 단계마다 모델과 지시 글의 해시를, 실행에 base 커밋을 적는다.
func TestRun_RecordsProvenance(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	db := withJournalFile(t, &d)
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		return `{"result":"done","modelUsage":{"claude-sonnet-4-5":{}}}`, os.WriteFile(filepath.Join(dir, "hello.txt"), []byte("ok\n"), 0o644)
	})
	var reviewPrompt string
	d.Reviewer = core.AgentFunc(func(_ context.Context, _, prompt string) (string, error) {
		reviewPrompt = prompt
		return `{"verdict":"approve","issues":[]}`, nil
	})
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	for name, want := range map[string][2]string{
		journal.StepAgent:  {"claude-sonnet-4-5", fmt.Sprintf("%x", sha256.Sum256([]byte(f.prompts[0])))},
		journal.StepReview: {"", fmt.Sprintf("%x", sha256.Sum256([]byte(reviewPrompt)))},
	} {
		var model, sha string
		if err := db.QueryRow(`SELECT model, prompt_sha FROM steps WHERE name = ?`, name).Scan(&model, &sha); err != nil || model != want[0] || sha != want[1] {
			t.Errorf("%s: 모델 %q, 해시 %q, 오류 %v", name, model, sha, err)
		}
	}
	head := git(t, f.origin, "rev-parse", "main")
	var base string
	if err := db.QueryRow(`SELECT base_sha FROM runs`).Scan(&base); err != nil || base != head {
		t.Errorf("base = %q, 기대 %q, 오류 = %v", base, head, err)
	}
}

// 상한을 적으면 지시 글을 비밀값을 가리고 UTF-8 글자 경계에서 잘라 남긴다. 0이면 남기지 않는다.
func TestRun_SavesPromptWithinCap(t *testing.T) {
	t.Parallel()
	task := ready("T-1")
	task.Body = "가나다 비밀 sekret-value-123\n" + task.Body
	run := func(maxBytes int) (dir string, prompt string) {
		t.Helper()
		d, f := setup(t, task)
		d.PromptDir = filepath.Join(t.TempDir(), "prompts")
		d.PromptMaxBytes = maxBytes
		d.Secrets = map[string]string{"GITHUB_TOKEN": "sekret-value-123"}
		d.Agent = writer(f, "ok\n")
		if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
			t.Fatalf("결과 = %+v, 오류 = %v", res, err)
		}
		return d.PromptDir, f.prompts[0]
	}

	dir, _ := run(0)
	if _, err := os.Stat(dir); !os.IsNotExist(err) {
		t.Errorf("상한 0인데 폴더를 만듦: %v", err)
	}

	dir, prompt := run(1 << 20)
	whole := strings.ReplaceAll(prompt, "sekret-value-123", "***")
	if raw, err := os.ReadFile(filepath.Join(dir, "1-1-agent.txt")); err != nil || string(raw) != whole {
		t.Errorf("지시 = %q, 오류 = %v", raw, err)
	}

	at := strings.Index(whole, "가나다") + 1 // 첫 글자 가운데
	dir, _ = run(at)
	if raw, err := os.ReadFile(filepath.Join(dir, "1-1-agent.txt")); err != nil || string(raw) != whole[:at-1]+promptCut {
		t.Errorf("잘린 지시 = %q, 오류 = %v", raw, err)
	}
}
