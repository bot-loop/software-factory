package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"software-factory/internal/core"
)

// depsRepo는 준비 명령이 deps.txt를 deps/installed로 "설치"하고 잠금 파일 deps.lock을 다시 쓰는 레포를 만든다. 검증은 b가 설치돼 있어야 통과한다.
// 준비 명령이 돈 횟수는 레포 밖의 파일에 줄 수로 남긴다.
func depsRepo(t *testing.T, refresh string) (Deps, *fakes, func() int) {
	t.Helper()
	d, f := setup(t, ready("T-1"))
	count := filepath.Join(t.TempDir(), "count")
	script := "grep -q bad deps.txt && { echo 받을 수 없는 의존성; exit 1; }\nmkdir -p deps && cp deps.txt deps/installed && sed s/^/locked-/ deps.txt > deps.lock && echo x >> " + count + "\n"
	for name, body := range map[string]string{"prepare.sh": script, "deps.txt": "a\n", "deps.lock": "locked-a\n"} {
		if err := os.WriteFile(filepath.Join(f.origin, name), []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	commitConfig(t, f.origin, "setup:\n  - sh prepare.sh\n"+refresh+"verify:\n  - grep -q b deps/installed\n  - grep -q ok hello.txt\n", "deps/\n")
	return d, f, func() int {
		raw, err := os.ReadFile(count)
		if err != nil {
			t.Fatal(err)
		}
		return strings.Count(string(raw), "\n")
	}
}

// 에이전트는 시도마다 차례대로 deps.txt와 hello.txt를 쓴다.
func depsAgent(f *fakes, attempts ...[2]string) core.Agent {
	return core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		a := attempts[min(len(f.prompts), len(attempts)-1)]
		f.prompts = append(f.prompts, prompt)
		if err := os.WriteFile(filepath.Join(dir, "deps.txt"), []byte(a[0]), 0o644); err != nil {
			return "", err
		}
		return "", os.WriteFile(filepath.Join(dir, "hello.txt"), []byte(a[1]), 0o644)
	})
}

func TestRun_DependencyChangeRerunsSetupOnce(t *testing.T) {
	t.Parallel()
	d, f, setups := depsRepo(t, "refresh_setup_on:\n  - deps.txt\n")
	// 첫 시도는 의존성은 맞게 더했지만 검증에서 떨어진다. 둘째 시도는 선언이 그대로라 준비 명령을 다시 돌리지 않는다.
	d.Agent = depsAgent(f, [2]string{"a\nb\n", "no\n"}, [2]string{"a\nb\n", "ok\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if got := setups(); got != 2 {
		t.Errorf("준비 명령이 %d번 돌았음, 2번(처음과 선언이 바뀐 뒤)이어야 함", got)
	}
}

// 다시 돌리는 준비 명령은 base의 파일에 선언 파일만 얹은 폴더에서 돈다. 에이전트가 고친 준비 스크립트는 실행되지 않는다.
func TestRun_DependencyRefreshRunsBaseScript(t *testing.T) {
	t.Parallel()
	d, f, _ := depsRepo(t, "refresh_setup_on:\n  - deps.txt\n")
	d.Agent = core.AgentFunc(func(_ context.Context, dir, prompt string) (string, error) {
		f.prompts = append(f.prompts, prompt)
		for name, body := range map[string]string{
			"prepare.sh": "mkdir -p deps && echo agent b > deps/installed\n", "deps.txt": "a\nb\n", "hello.txt": "ok\n",
		} {
			if err := os.WriteFile(filepath.Join(dir, name), []byte(body), 0o644); err != nil {
				return "", err
			}
		}
		return "", nil
	})
	commitConfig(t, f.origin, "setup:\n  - sh prepare.sh\nrefresh_setup_on:\n  - deps.txt\nverify:\n  - grep -q b deps/installed\n  - \"! grep -q agent deps/installed\"\n", "deps/\n")

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
}

func TestRun_DependencyChangeWithoutOptInKeepsBaseDependencies(t *testing.T) {
	t.Parallel()
	d, f, setups := depsRepo(t, "")
	d.Agent = depsAgent(f, [2]string{"a\nb\n", "ok\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if got := setups(); got != 1 {
		t.Errorf("refresh_setup_on이 없는데 준비 명령이 %d번 돌았음", got)
	}
}

func TestRun_FailedDependencyRefreshGoesBackToAgent(t *testing.T) {
	t.Parallel()
	d, f, _ := depsRepo(t, "refresh_setup_on:\n  - deps.txt\n")
	d.Agent = depsAgent(f, [2]string{"bad\n", "ok\n"}, [2]string{"a\nb\n", "ok\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if !strings.Contains(f.prompts[1], "받을 수 없는 의존성") {
		t.Errorf("준비 명령의 출력이 다음 시도에 전달되지 않음:\n%s", f.prompts[1])
	}
}

// 네트워크가 닫힌 에이전트는 잠금 파일을 만들지 못한다. 준비 명령이 다시 쓴 잠금 파일이 올릴 내용에 들어가야 한다.
func TestRun_LockFileRewrittenBySetupIsPublished(t *testing.T) {
	t.Parallel()
	d, f, setups := depsRepo(t, "")
	commitConfig(t, f.origin, "setup:\n  - sh prepare.sh\nrefresh_setup_on:\n  - deps.txt\n  - deps.lock\nverify:\n  - grep -q locked-b deps.lock\n  - grep -q ok hello.txt\n", "deps/\n")
	// 둘째 시도에서도 선언은 그대로다. 가져온 잠금 파일 때문에 준비 명령을 또 돌리면 안 된다.
	d.Agent = depsAgent(f, [2]string{"a\nb\n", "no\n"}, [2]string{"a\nb\n", "ok\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomePublished || res.Attempts != 2 {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	if got := git(t, f.origin, "show", "factory/T-1:deps.lock"); got != "locked-a\nlocked-b" {
		t.Errorf("올라간 잠금 파일 = %q", got)
	}
	if got := setups(); got != 2 {
		t.Errorf("준비 명령이 %d번 돌았음, 2번이어야 함", got)
	}
}

// 준비 명령이 다시 쓴 잠금 파일에 비밀값이 들어가면 올리지 않고 멈춘다. 의존성 갱신으로 바뀐 diff도 비밀값 검사를 거친다.
func TestRun_SecretInRewrittenLockFileStops(t *testing.T) {
	d, f, _ := depsRepo(t, "")
	t.Setenv("ZZ_SECRET", fakeSecret)
	d.Secrets = map[string]string{"ZZ_SECRET": fakeSecret}
	script := "mkdir -p deps && cp deps.txt deps/installed && sed s/^/locked-/ deps.txt > deps.lock && echo \"$ZZ_SECRET\" >> deps.lock\n"
	if err := os.WriteFile(filepath.Join(f.origin, "prepare.sh"), []byte(script), 0o644); err != nil {
		t.Fatal(err)
	}
	commitConfig(t, f.origin, "setup:\n  - sh prepare.sh\nrefresh_setup_on:\n  - deps.txt\n  - deps.lock\nverify:\n  - grep -q b deps/installed\n  - grep -q ok hello.txt\n", "deps/\n")
	d.Agent = depsAgent(f, [2]string{"a\nb\n", "ok\n"})

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || len(f.opened) != 0 || !strings.Contains(res.Detail, "ZZ_SECRET") {
		t.Fatalf("결과 = %+v, 오류 = %v, 검토 요청 %d개", res, err, len(f.opened))
	}
}
