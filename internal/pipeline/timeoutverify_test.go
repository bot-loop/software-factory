package pipeline

import (
	"context"
	"database/sql"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"testing/synctest"
	"time"

	"software-factory/internal/core"
	"software-factory/internal/journal"
	"software-factory/internal/runner"
)

// 이 파일의 테스트는 synctest의 가짜 시계로 돈다. 시계는 모든 고루틴이 ctx 같은 채널만 기다릴 때 움직인다.
// git과 검증 명령을 기다리는 동안에는 서 있어서, 부하로 준비가 느려도 상한은 에이전트가 멈춘 뒤에 온다.
// 상한을 거는 코드가 없으면 멈춘 에이전트를 깨울 것이 없어 synctest가 교착으로 실패시킨다.
const testTimeout = 8 * time.Second

// hanging은 files를 쓰고 시간 상한이 올 때까지 끝나지 않는 구현 에이전트다.
func hanging(t *testing.T, files map[string]string) core.Agent {
	return core.AgentFunc(func(ctx context.Context, dir, _ string) (string, error) {
		for name, content := range files {
			p := filepath.Join(dir, name)
			if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
				t.Error(err)
			}
			if err := os.WriteFile(p, []byte(content), 0o644); err != nil {
				t.Error(err)
			}
		}
		<-ctx.Done()
		return "", ctx.Err()
	})
}

type ranCommand struct {
	phase   runner.Phase
	command string
}

// recording은 돌린 명령과 단계를 적는 실행기다. onRun이 있으면 명령마다 먼저 부른다.
type recording struct {
	mu    sync.Mutex
	runs  []ranCommand
	onRun func(command string)
}

func (r *recording) Run(ctx context.Context, dir string, phase runner.Phase, argv []string, stdin string) (string, int, error) {
	r.mu.Lock()
	r.runs = append(r.runs, ranCommand{phase, argv[len(argv)-1]})
	r.mu.Unlock()
	if r.onRun != nil {
		r.onRun(argv[len(argv)-1])
	}
	return runner.Host{}.Run(ctx, dir, phase, argv, stdin)
}

// hangingVerify는 검증 명령이 상한까지 끝나지 않는 실행기다. 진짜 프로세스를 기다리면 가짜 시계가 가지 않아 ctx만 기다린다.
type hangingVerify struct{ runner.Host }

func (h hangingVerify) Run(ctx context.Context, dir string, phase runner.Phase, argv []string, stdin string) (string, int, error) {
	if phase != runner.PhaseVerify {
		return h.Host.Run(ctx, dir, phase, argv, stdin)
	}
	<-ctx.Done()
	return "", -1, ctx.Err()
}

// timedOut은 시간 상한을 넘겨 끝나는 실행을 돌리고 timeout_verify 단계를 읽는다.
func timedOut(t *testing.T, d *Deps, db *sql.DB, files map[string]string) (res Result, ok bool, detail string) {
	t.Helper()
	d.MaxDuration = testTimeout
	d.Agent = hanging(t, files)
	res, err := Run(context.Background(), *d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if got := causes(t, *d); !slices.Equal(got, []journal.CauseStat{{Cause: core.CauseTimeout, Runs: 1}}) {
		t.Errorf("원인 = %+v", got)
	}
	if err := db.QueryRow(`SELECT ok, detail FROM steps WHERE name = ?`, journal.StepTimeoutVerify).Scan(&ok, &detail); err != nil {
		t.Fatal(err)
	}
	return res, ok, detail
}

func TestTimeout_RecordsVerifyResult(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		d, f := setup(t, ready("T-1"))
		db := withJournalFile(t, &d)
		res, ok, detail := timedOut(t, &d, db, map[string]string{"hello.txt": "bad\n"})
		if ok || detail != "grep -q ok hello.txt" {
			t.Errorf("단계 = %v %q", ok, detail)
		}
		want := "시간 상한 8s을 넘겨 멈췄습니다.\n시간 초과 뒤 검증: 실패 (grep -q ok hello.txt)"
		if res.Detail != want || !strings.Contains(strings.Join(f.tracker.comments["T-1"], "\n"), want) {
			t.Errorf("사유 = %q", res.Detail)
		}
	})
}

func TestTimeout_PassingVerifyIsNotPublished(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		d, f := setup(t, ready("T-1"))
		db := withJournalFile(t, &d)
		res, ok, detail := timedOut(t, &d, db, map[string]string{"hello.txt": "ok\n"})
		if !ok || detail != "" || !strings.HasSuffix(res.Detail, "시간 초과 뒤 검증: 통과") {
			t.Errorf("단계 = %v %q, 사유 %q", ok, detail, res.Detail)
		}
		noPush(t, f)
	})
}

func TestTimeout_ProtectedChangeIsNotRun(t *testing.T) {
	t.Parallel()
	scoped := ready("T-1")
	scoped.Body += "\n## 범위\n\n- 고쳐도 되는 경로: `docs/`\n"
	for name, c := range map[string]struct {
		task  core.Task
		files map[string]string
		want  string
	}{
		"보호 경로":      {ready("T-1"), map[string]string{"hello.txt": "ok\n", ".factory.yaml": "verify: [\"true\"]\n"}, "보호 경로를 바꿈: .factory.yaml"},
		"범위 밖":       {scoped, map[string]string{"hello.txt": "ok\n"}, "일감이 정한 범위 밖을 바꿈: hello.txt"},
		"비밀값":        {ready("T-1"), map[string]string{"hello.txt": "ok dummy-secret-value\n"}, "비밀값이 들어 있음: API_TOKEN"},
		"이진 파일의 비밀값": {ready("T-1"), map[string]string{"hello.txt": "ok\x00dummy-secret-value\n"}, "비밀값이 들어 있음: API_TOKEN"},
		"변경 없음":      {ready("T-1"), nil, "변경 없음"},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			synctest.Test(t, func(t *testing.T) {
				d, f := setup(t, c.task)
				db := withJournalFile(t, &d)
				rec := &recording{}
				d.Runner = rec
				d.Secrets = map[string]string{"API_TOKEN": "dummy-secret-value"}
				_, ok, detail := timedOut(t, &d, db, c.files)
				if ok || detail != c.want {
					t.Errorf("단계 = %v %q, 기대 %q", ok, detail, c.want)
				}
				if len(rec.runs) != 0 {
					t.Errorf("명령을 돌렸음: %+v", rec.runs)
				}
				noPush(t, f)
			})
		})
	}
}

func TestTimeout_UsesVerifyPhaseOnly(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		d, f := setup(t, ready("T-1"))
		commit(t, f.origin, ".factory.yaml", "setup:\n  - echo setup\nverify:\n  - echo verify\nrefresh_setup_on: [deps.txt]\n")
		db := withJournalFile(t, &d)
		rec := &recording{}
		d.Runner = rec
		_, ok, detail := timedOut(t, &d, db, map[string]string{"deps.txt": "new\n"})
		want := []ranCommand{{runner.PhaseSetup, "echo setup"}, {runner.PhaseVerify, "echo verify"}}
		if !slices.Equal(rec.runs, want) {
			t.Errorf("돌린 명령 = %+v, 기대 %+v", rec.runs, want)
		}
		if !ok || detail != "의존성 다시 받지 않음" {
			t.Errorf("단계 = %v %q", ok, detail)
		}
	})
}

func TestTimeout_BeforeSetupIsNotRun(t *testing.T) {
	t.Parallel()
	d, _ := setup(t, ready("T-1"))
	db := withJournalFile(t, &d)
	d.MaxDuration = time.Nanosecond // 진짜 시계로 돈다. 시작할 때 이미 지나 있어 느릴수록 어긋날 일이 없다
	d.Agent = forbidden(t)
	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || !strings.HasSuffix(res.Detail, "실패 (준비 전이라 돌리지 않음)") {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	var ok bool
	if err := db.QueryRow(`SELECT ok FROM steps WHERE name = ?`, journal.StepTimeoutVerify).Scan(&ok); err != nil || ok {
		t.Errorf("ok = %v, %v", ok, err)
	}
}

func TestTimeout_VerifyHasItsOwnLimit(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		d, _ := setup(t, ready("T-1"))
		db := withJournalFile(t, &d)
		d.Runner = hangingVerify{}
		d.TimeoutVerify = 3 * time.Second
		started := time.Now()
		_, ok, detail := timedOut(t, &d, db, map[string]string{"hello.txt": "ok\n"})
		if ok || detail != "검증도 시간을 넘김" {
			t.Errorf("단계 = %v %q", ok, detail)
		}
		if took := time.Since(started); took != testTimeout+d.TimeoutVerify {
			t.Errorf("걸린 시간 = %s, 기대 %s", took, testTimeout+d.TimeoutVerify)
		}
	})
}

// 뒤 검증 중에 사람이 멈추면 실행을 닫지 않고 둔다.
func TestTimeout_StopDuringVerifyLeavesRunOpen(t *testing.T) {
	t.Parallel()
	synctest.Test(t, func(t *testing.T) {
		d, _ := setup(t, ready("T-1"))
		db := withJournalFile(t, &d)
		ctx, cancel := context.WithCancel(context.Background())
		defer cancel()
		d.Runner = &recording{onRun: func(string) { cancel() }}
		d.MaxDuration = testTimeout
		d.Agent = hanging(t, map[string]string{"hello.txt": "ok\n"})
		if _, err := Run(ctx, d, "T-1"); err == nil {
			t.Fatal("멈췄는데 오류가 없음")
		}
		open, err := d.Journal.Unfinished()
		if err != nil || len(open) != 1 {
			t.Errorf("닫히지 않은 실행 = %v, %v", open, err)
		}
		var n int
		if err := db.QueryRow(`SELECT COUNT(*) FROM steps WHERE name = ?`, journal.StepTimeoutVerify).Scan(&n); err != nil || n != 0 {
			t.Errorf("단계 %d개, %v", n, err)
		}
	})
}
