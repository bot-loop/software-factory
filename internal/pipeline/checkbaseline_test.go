package pipeline

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
)

// baselineSetup은 점검 설정과 파일을 커밋한 대상 레포에 기준선을 붙인다.
func baselineSetup(t *testing.T, checks string, files map[string]string) (Deps, *fakes) {
	t.Helper()
	d, f := setup(t)
	commitTree(t, f.origin, map[string]string{".factory.yaml": "verify:\n  - \"true\"\n" + checks})
	commitTree(t, f.origin, files)
	d.CheckBaseline = &CheckBaseline{Path: filepath.Join(t.TempDir(), "checks-baseline.json")}
	return d, f
}

func commitTree(t *testing.T, origin string, files map[string]string) {
	t.Helper()
	for name, text := range files {
		if err := os.WriteFile(filepath.Join(origin, name), []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	git(t, origin, "add", "-A")
	git(t, origin, "commit", "--quiet", "--allow-empty", "-m", "change")
}

func later(d *Deps, by time.Duration) {
	at := d.Now().Add(by)
	d.Now = func() time.Time { return at }
}

func scoutOne(t *testing.T, d Deps) CheckResult {
	t.Helper()
	results, err := Scout(context.Background(), d)
	if err != nil || len(results) != 1 {
		t.Fatalf("결과 = %+v, 오류 = %v", results, err)
	}
	return results[0]
}

// 실패 출력은 파일 msg의 내용이다.
const failingCheck = "checks:\n  - {name: 점검, run: \"cat msg; exit 1\"}\n"

func closeTask(f *fakes, id string) { f.tracker.tasks[id].Status = core.StatusDone }

func TestScout_SameFailureDoesNotRecreateClosedTask(t *testing.T) {
	t.Parallel()
	d, f := baselineSetup(t, failingCheck, map[string]string{"msg": "a.go:3: 낡음\n"})
	first := scoutOne(t, d)
	if !first.Created || first.Same {
		t.Fatalf("첫 점검 = %+v", first)
	}
	closeTask(f, first.TaskID)
	later(&d, day)
	// 줄 번호만 밀린 것은 같은 결과다
	commitTree(t, f.origin, map[string]string{"msg": "a.go:9: 낡음\n"})
	for range 2 {
		again := scoutOne(t, d)
		if !again.Same || again.Created || again.Passed || again.TaskID != first.TaskID {
			t.Fatalf("다시 = %+v", again)
		}
		later(&d, day)
	}
	if len(f.tracker.tasks) != 1 || len(f.notified) != 1 {
		t.Errorf("일감 %d개, 알림 %v", len(f.tracker.tasks), f.notified)
	}
}

func TestScout_DifferentFailureCreatesTask(t *testing.T) {
	t.Parallel()
	d, f := baselineSetup(t, failingCheck, map[string]string{"msg": "첫 문제\n"})
	first := scoutOne(t, d)
	closeTask(f, first.TaskID)
	later(&d, day)
	commitTree(t, f.origin, map[string]string{"msg": "다른 문제\n"})
	second := scoutOne(t, d)
	if second.Same || !second.Created || second.TaskID == first.TaskID {
		t.Fatalf("결과 = %+v", second)
	}
}

// 통과했다가 다시 같은 실패가 나면 새 일감이다.
func TestScout_FailureAfterPassCreatesTask(t *testing.T) {
	t.Parallel()
	d, f := baselineSetup(t, "checks:\n  - {name: 점검, run: \"test ! -s msg\"}\n", map[string]string{"msg": "x\n"})
	first := scoutOne(t, d)
	closeTask(f, first.TaskID)
	commitTree(t, f.origin, map[string]string{"msg": ""})
	later(&d, day)
	if res := scoutOne(t, d); !res.Passed {
		t.Fatalf("결과 = %+v", res)
	}
	commitTree(t, f.origin, map[string]string{"msg": "x\n"})
	later(&d, day)
	if res := scoutOne(t, d); res.Same || !res.Created {
		t.Fatalf("결과 = %+v", res)
	}
}

func TestScout_FullPassIgnoresBaseline(t *testing.T) {
	t.Parallel()
	d, f := baselineSetup(t, failingCheck, map[string]string{"msg": "문제\n"})
	first := scoutOne(t, d)
	closeTask(f, first.TaskID)
	later(&d, 7*day)
	full := scoutOne(t, d)
	if full.Same || !full.Created {
		t.Fatalf("주기가 지난 점검 = %+v", full)
	}
	// 전체로 돌린 때부터 다시 잰다
	closeTask(f, full.TaskID)
	later(&d, day)
	if res := scoutOne(t, d); !res.Same || res.TaskID != full.TaskID {
		t.Fatalf("그다음 날 = %+v", res)
	}
}

// 점검 설정이 바뀌면 지난 결과와 견주지 않는다.
func TestScout_ChangedCommandRunsFully(t *testing.T) {
	t.Parallel()
	d, f := baselineSetup(t, failingCheck, map[string]string{"msg": "문제\n"})
	first := scoutOne(t, d)
	closeTask(f, first.TaskID)
	later(&d, day)
	commitTree(t, f.origin, map[string]string{".factory.yaml": "verify:\n  - \"true\"\nchecks:\n  - {name: 점검, run: \"cat msg; exit 3\"}\n"})
	if res := scoutOne(t, d); res.Same || !res.Created {
		t.Fatalf("결과 = %+v", res)
	}
}

// ran은 명령이 불린 것을 저장소 밖 파일에 적는 점검이다.
func ran(t *testing.T, extra string) (check string, count func() int) {
	t.Helper()
	log := filepath.Join(t.TempDir(), "ran")
	return "checks:\n  - name: 점검\n    run: echo x >> " + log + "\n" + extra, func() int {
		raw, err := os.ReadFile(log)
		if err != nil && !errors.Is(err, os.ErrNotExist) {
			t.Fatal(err)
		}
		return strings.Count(string(raw), "x")
	}
}

func TestScout_SkipsWhenPathsUnchanged(t *testing.T) {
	t.Parallel()
	check, count := ran(t, "    paths: [\"*.go\"]\n")
	d, f := baselineSetup(t, "setup:\n  - test ! -f no-setup\n"+check, map[string]string{"a.go": "package a\n"})
	scoutOne(t, d)
	later(&d, day)
	// 돌릴 점검이 없으면 준비 명령도 돌리지 않는다. 돌리면 no-setup 때문에 실패한다
	commitTree(t, f.origin, map[string]string{"no-setup": "", "doc.md": "x\n"})
	if res := scoutOne(t, d); res.Skipped != "바뀐 파일 없음" || res.Passed || count() != 1 {
		t.Fatalf("결과 = %+v, 실행 %d번", res, count())
	}
	git(t, f.origin, "rm", "--quiet", "no-setup")
	commitTree(t, f.origin, map[string]string{"a.go": "package a\n\nfunc F() {}\n"})
	if res := scoutOne(t, d); res.Skipped != "" || !res.Passed || count() != 2 {
		t.Fatalf("경로가 바뀐 뒤 = %+v, 실행 %d번", res, count())
	}
}

func TestScout_UnknownBaseRunsCheck(t *testing.T) {
	t.Parallel()
	check, count := ran(t, "    paths: [\"*.go\"]\n")
	d, _ := baselineSetup(t, check, nil)
	scoutOne(t, d)
	records, err := d.CheckBaseline.load()
	if err != nil {
		t.Fatal(err)
	}
	record := records.Checks["점검"]
	record.BaseSHA = strings.Repeat("0", 40)
	records.Checks["점검"] = record
	if err := d.CheckBaseline.save(records); err != nil {
		t.Fatal(err)
	}
	later(&d, day)
	if res := scoutOne(t, d); res.Skipped != "" || count() != 2 {
		t.Fatalf("결과 = %+v, 실행 %d번", res, count())
	}
}

func TestScout_EveryHasSlack(t *testing.T) {
	t.Parallel()
	check, count := ran(t, "    every: 7\n")
	d, _ := baselineSetup(t, "checks_full_every: 30\n"+check, nil)
	scoutOne(t, d)
	later(&d, 7*day-2*time.Hour)
	if res := scoutOne(t, d); res.Skipped != "주기 전" || count() != 1 {
		t.Fatalf("간격 전 = %+v, 실행 %d번", res, count())
	}
	later(&d, 2*time.Hour-5*time.Second)
	if res := scoutOne(t, d); res.Skipped != "" || count() != 2 {
		t.Fatalf("몇 초 이른 cron = %+v, 실행 %d번", res, count())
	}
}

func TestScout_CreateFailureKeepsBaseline(t *testing.T) {
	t.Parallel()
	d, f := baselineSetup(t, failingCheck, map[string]string{"msg": "문제\n"})
	d.Tracker = brokenCreate{f.tracker}
	if _, err := Scout(context.Background(), d); err == nil {
		t.Fatal("일감 만들기 실패가 오류가 아님")
	}
	if _, err := os.Stat(d.CheckBaseline.Path); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("기준선이 남음: %v", err)
	}
	d.Tracker = f.tracker
	if res := scoutOne(t, d); !res.Created {
		t.Fatalf("다음 점검 = %+v", res)
	}
}

type brokenCreate struct{ *memTracker }

func (brokenCreate) Create(context.Context, string, string) (string, bool, error) {
	return "", false, errors.New("창구 오류")
}

func TestScout_PassingCheckWarnings(t *testing.T) {
	t.Parallel()
	d, _ := baselineSetup(t, "checks:\n  - {name: 점검, run: \"echo 조용; i=0; while [ $i -lt 23 ]; do echo 경고 $i; i=$((i+1)); done\"}\n", nil)
	res := scoutOne(t, d)
	if len(res.Warnings) != 21 || res.Warnings[0] != "경고 0" || res.Warnings[20] != "경고\t그 밖 3개" {
		t.Fatalf("경고 = %q", res.Warnings)
	}
}

func TestCheckBaseline_CorruptFileIsError(t *testing.T) {
	t.Parallel()
	for name, content := range map[string]string{"JSON 아님": "{", "모르는 version": `{"version": 2, "checks": {}}`} {
		d, _ := baselineSetup(t, failingCheck, map[string]string{"msg": "문제\n"})
		if err := os.WriteFile(d.CheckBaseline.Path, []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
		_, err := Scout(context.Background(), d)
		if err == nil || !strings.Contains(err.Error(), "파일을 지우면") {
			t.Errorf("%s: 오류 = %v", name, err)
		}
		if raw, err := os.ReadFile(d.CheckBaseline.Path); err != nil || string(raw) != content {
			t.Errorf("%s: 파일이 바뀜: %q %v", name, raw, err)
		}
	}
}

func TestCheckFingerprint_IgnoresNoise(t *testing.T) {
	t.Parallel()
	a := checkFingerprint("\x1b[31mFAIL\x1b[0m /w/tree/a.go:12:3: 낡음 (1.23s)\n2026-12-23T01:02:03Z 0xc000123\nb 45ms 1m2.5s\n\n", "/w/tree")
	b := checkFingerprint("b 7µs 3s  \nFAIL /other/a.go:99:1: 낡음 (80ms)\n2027-01-01T00:00:00+09:00 0xdeadbeef\n", "/other")
	b2 := checkFingerprint("b 7µs 3s\nFAIL /other/a.go:99:1: 낡음 (80ms)\nFAIL /other/a.go:7:2: 낡음 (80ms)\n2027-01-01T00:00:00+09:00 0xdeadbeef\n", "/other")
	if a != b || a != b2 {
		t.Errorf("지문이 다름: %s %s %s", a, b, b2)
	}
}

func TestCheckFingerprint_KeepsNames(t *testing.T) {
	t.Parallel()
	base := checkFingerprint("a.go:1: unreachable func: Foo\ncoverage 41%\n", "/w")
	for _, other := range []string{
		"a.go:1: unreachable func: Bar\ncoverage 41%\n",
		"b.go:1: unreachable func: Foo\ncoverage 41%\n",
		"a.go:1: unreachable func: Foo\ncoverage 42%\n",
	} {
		if checkFingerprint(other, "/w") == base {
			t.Errorf("같은 지문: %q", other)
		}
	}
}
