package runner

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"testing"
)

// argSep는 대역 기록에서 인자 하나가 끝났음을 나타낸다. 인자 안에 공백이 있어도 경계가 남도록 공백 대신 이 글자를 쓴다.
const argSep = "\x1f"

// fakeDocker는 PATH 맨 앞에 docker 대역을 두고, 대역이 받은 인자를 적을 파일을 돌려준다.
// 호출 하나가 한 줄이고, 인자마다 뒤에 argSep를 붙인다.
// 실제 Docker 없이 이 패키지가 docker CLI를 어떤 순서와 인자로 부르는지 본다.
// 대역의 동작: FAKE_DOCKER_FAIL과 첫 인자가 같으면 1로 끝난다. "run --rm"은 표준 입력을 그대로 내고 FAKE_DOCKER_EXIT로 끝난다.
// "ps"는 컨테이너 c1 c2를, "network ls"는 네트워크 n1을 낸다.
func fakeDocker(t *testing.T) string {
	t.Helper()
	bin := t.TempDir()
	script := `#!/bin/sh
printf '%s\037' "$@" >> "$FAKE_DOCKER_LOG"
printf '\n' >> "$FAKE_DOCKER_LOG"
[ "$1" = "$FAKE_DOCKER_FAIL" ] && { echo "대역 실패" >&2; exit 1; }
case "$1 $2" in
"run --rm") cat; exit "${FAKE_DOCKER_EXIT:-0}" ;;
"ps -aq") echo "c1 c2" ;;
"network ls") echo n1 ;;
esac
exit 0
`
	if err := os.WriteFile(filepath.Join(bin, "docker"), []byte(script), 0o755); err != nil {
		t.Fatal(err)
	}
	log := filepath.Join(t.TempDir(), "docker.log")
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))
	t.Setenv("FAKE_DOCKER_LOG", log)
	t.Setenv("FAKE_DOCKER_FAIL", "")
	t.Setenv("FAKE_DOCKER_EXIT", "0")
	return log
}

// calls는 대역이 받은 호출마다 인자 목록이다. 한 번도 불리지 않았으면 비어 있다.
func calls(t *testing.T, log string) [][]string {
	t.Helper()
	b, err := os.ReadFile(log)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		t.Fatal(err)
	}
	var out [][]string
	for _, line := range strings.Split(strings.TrimSuffix(string(b), "\n"), "\n") {
		out = append(out, strings.Split(strings.TrimSuffix(line, argSep), argSep))
	}
	return out
}

// hasRun은 args 안에 run이 이 순서대로 붙어 있는지 본다.
func hasRun(args []string, run ...string) bool {
	for i := 0; i+len(run) <= len(args); i++ {
		if slices.Equal(args[i:i+len(run)], run) {
			return true
		}
	}
	return false
}

func sameCalls(a, b [][]string) bool {
	return slices.EqualFunc(a, b, func(x, y []string) bool { return slices.Equal(x, y) })
}

// 대역 기록이 공백이 든 인자를 쪼개지 않고, 쪼개진 인자와 구별하는지 본다.
func TestFakeDocker_KeepsArgBoundaries(t *testing.T) {
	log := fakeDocker(t)
	if err := docker(context.Background(), "a b", "c"); err != nil {
		t.Fatal(err)
	}
	if err := docker(context.Background(), "a", "b", "c"); err != nil {
		t.Fatal(err)
	}
	want := [][]string{{"a b", "c"}, {"a", "b", "c"}}
	if got := calls(t, log); !sameCalls(got, want) {
		t.Errorf("기록 = %q\n기대 %q", got, want)
	}
}

func TestHost_EmptyCommandAndStopped(t *testing.T) {
	if _, exit, err := (Host{}).Run(context.Background(), t.TempDir(), PhaseVerify, nil, ""); err == nil || exit != -1 {
		t.Errorf("빈 명령: exit=%d err=%v", exit, err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, exit, err := (Host{}).Run(ctx, t.TempDir(), PhaseVerify, []string{"true"}, ""); !errors.Is(err, context.Canceled) || exit != -1 {
		t.Errorf("멈춘 명령은 실패한 명령이 아니라 멈춤이어야 함: exit=%d err=%v", exit, err)
	}
}

func TestDockerArgs_LimitsOwnerAndHome(t *testing.T) {
	d := Docker{Image: "img", CPUs: "2", Owner: "o1"}
	args := d.Args("n", "/w/tree", PhaseVerify, []string{"x"}, nil)
	user := strconv.Itoa(os.Getuid()) + ":" + strconv.Itoa(os.Getgid())
	for _, want := range [][]string{
		{"--cpus", "2"},
		{"--label", "factory.owner=o1"},
		{"-v", "/w/tree.home:/home/agent"},
		{"-e", "HOME=/home/agent"},
		{"--user", user},
		{"--name", "n"},
		{"--network", "none"},
	} {
		if !hasRun(args, want...) {
			t.Errorf("인자에 %q 없음: %q", want, args)
		}
	}
	if !slices.Equal(args[len(args)-2:], []string{"img", "x"}) {
		t.Errorf("이미지와 명령이 끝에 있어야 함: %q", args)
	}
	if slices.Contains(args, "--memory") {
		t.Errorf("Memory를 정하지 않았는데 --memory가 있음: %q", args)
	}
	if got := HomeDir("/w/tree/"); got != "/w/tree.home" {
		t.Errorf("HomeDir = %q", got)
	}
	if got := (Docker{}).label(); got != nil {
		t.Errorf("Owner가 없으면 표를 붙이지 않아야 함: %v", got)
	}
}

// 명령이나 이미지가 없거나 홈 폴더를 만들 수 없으면 docker를 부르기 전에 멈춘다.
func TestDockerRun_RefusesBeforeCallingDocker(t *testing.T) {
	log := fakeDocker(t)
	file := filepath.Join(t.TempDir(), "file")
	if err := os.WriteFile(file, nil, 0o644); err != nil {
		t.Fatal(err)
	}
	for _, c := range []struct {
		name string
		d    Docker
		dir  string
		argv []string
	}{
		{"빈 명령", Docker{Image: "img"}, t.TempDir(), nil},
		{"이미지 없음", Docker{}, t.TempDir(), []string{"x"}},
		{"홈 폴더 못 만듦", Docker{Image: "img"}, filepath.Join(file, "tree"), []string{"x"}},
	} {
		if _, exit, err := c.d.Run(context.Background(), c.dir, PhaseVerify, c.argv, ""); err == nil || exit != -1 {
			t.Errorf("%s: exit=%d err=%v", c.name, exit, err)
		}
	}
	if got := calls(t, log); len(got) != 0 {
		t.Errorf("docker를 불렀음: %q", got)
	}
}

func TestDockerRun_PassesStdinAndExitCode(t *testing.T) {
	log := fakeDocker(t)
	dir := filepath.Join(t.TempDir(), "tree")
	t.Setenv("FAKE_DOCKER_EXIT", "3")
	argv := []string{"sh", "-c", "go test"}
	d := Docker{Image: "img"}
	out, exit, err := d.Run(context.Background(), dir, PhaseVerify, argv, "입력")
	if err != nil || exit != 3 || out != "입력" {
		t.Errorf("out=%q exit=%d err=%v", out, exit, err)
	}
	got := calls(t, log)
	if len(got) != 1 {
		t.Fatalf("docker 호출 = %q", got)
	}
	call := got[0]
	if len(call) < 5 || !slices.Equal(call[:4], []string{"run", "--rm", "-i", "--name"}) || !strings.HasPrefix(call[4], "factory-") {
		t.Fatalf("docker run 앞부분 = %q", call)
	}
	if !hasRun(call, "--network", "none") || !slices.Equal(call[len(call)-4:], []string{"img", "sh", "-c", "go test"}) {
		t.Errorf("docker 호출 = %q", call)
	}
	if want := d.Args(call[4], dir, PhaseVerify, argv, nil); !slices.Equal(call, want) {
		t.Errorf("docker 호출 = %q\n기대 %q", call, want)
	}
	if info, err := os.Stat(HomeDir(dir)); err != nil || !info.IsDir() {
		t.Errorf("홈 폴더를 만들지 않음: %v", err)
	}

	// 125는 컨테이너 안 명령이 아니라 docker 자체의 실패다
	t.Setenv("FAKE_DOCKER_EXIT", "125")
	_, exit, err = d.Run(context.Background(), dir, PhaseVerify, []string{"x"}, "Unable to find image")
	if exit != 125 || err == nil || !strings.Contains(err.Error(), "Unable to find image") {
		t.Errorf("docker 실패: exit=%d err=%v", exit, err)
	}
}

// 허용 목록이 있으면 에이전트 컨테이너는 바깥과 끊긴 네트워크에서 프록시를 거쳐 나가고, 끝나면 둘을 치운다.
func TestDockerRun_AllowlistOpensAndClosesEgress(t *testing.T) {
	log := fakeDocker(t)
	d := Docker{Image: "img", AgentAllow: []string{"api.example.com", "b.example.com"}, ProxyImage: "proxy-img", Owner: "o1"}
	if _, exit, err := d.Run(context.Background(), t.TempDir(), PhaseAgent, []string{"agent"}, ""); err != nil || exit != 0 {
		t.Fatalf("exit=%d err=%v", exit, err)
	}
	got := calls(t, log)
	if len(got) != 7 {
		t.Fatalf("docker 호출 %d번: %q", len(got), got)
	}
	network := got[0][len(got[0])-1]
	if !strings.HasPrefix(network, "factory-net-") {
		t.Fatalf("네트워크 이름 = %q", network)
	}
	proxy := "factory-proxy-" + strings.TrimPrefix(network, "factory-net-")
	want := [][]string{
		{"network", "create", "--internal", "--label", "factory.owner=o1", network},
		{"run", "-d", "--name", proxy, "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
			"--label", "factory.owner=o1", "-e", "ALLOW=api.example.com,b.example.com", "proxy-img"},
		{"network", "connect", network, proxy},
		{"exec", proxy, "nc", "-z", "127.0.0.1", "8888"},
	}
	for i, w := range want {
		if !slices.Equal(got[i], w) {
			t.Errorf("%d번째 호출 = %q\n기대 %q", i+1, got[i], w)
		}
	}
	agent := got[4]
	for _, w := range [][]string{{"--network", network}, {"-e", "HTTPS_PROXY=http://" + proxy + ":8888"}} {
		if !hasRun(agent, w...) {
			t.Errorf("에이전트 컨테이너 인자에 %q 없음: %q", w, agent)
		}
	}
	if !slices.Equal(agent[len(agent)-2:], []string{"img", "agent"}) {
		t.Errorf("에이전트 컨테이너 인자 끝 = %q", agent)
	}
	cleanup := [][]string{{"rm", "-f", proxy}, {"network", "rm", network}}
	if !sameCalls(got[5:], cleanup) {
		t.Errorf("치우기 = %q\n기대 %q", got[5:], cleanup)
	}
}

// 네트워크를 만들지 못하면 컨테이너를 띄우지 않고, 만들다 만 것을 치운다.
func TestDockerRun_EgressFailureCleansUp(t *testing.T) {
	log := fakeDocker(t)
	t.Setenv("FAKE_DOCKER_FAIL", "network")
	d := Docker{Image: "img", AgentAllow: []string{"a.example.com"}, ProxyImage: "proxy-img"}
	_, exit, err := d.Run(context.Background(), t.TempDir(), PhaseAgent, []string{"agent"}, "")
	if exit != -1 || err == nil || !strings.Contains(err.Error(), "에이전트 네트워크 준비") {
		t.Errorf("exit=%d err=%v", exit, err)
	}
	got := calls(t, log)
	if len(got) != 3 || len(got[0]) != 4 || !slices.Equal(got[0][:3], []string{"network", "create", "--internal"}) {
		t.Fatalf("docker 호출 = %q", got)
	}
	network := got[0][3]
	proxy := "factory-proxy-" + strings.TrimPrefix(network, "factory-net-")
	want := [][]string{{"rm", "-f", proxy}, {"network", "rm", network}}
	if !strings.HasPrefix(network, "factory-net-") || !sameCalls(got[1:], want) {
		t.Errorf("치우기 = %q\n기대 %q (네트워크 %q)", got[1:], want, network)
	}
}

// 다 쓴 네트워크를 치우지 못하면 실행 결과는 그대로 두고 Logf로 알린다.
func TestDockerRun_ReportsCleanupFailure(t *testing.T) {
	fakeDocker(t)
	t.Setenv("FAKE_DOCKER_FAIL", "rm")
	var logged []string
	d := Docker{Image: "img", AgentAllow: []string{"a.example.com"}, ProxyImage: "proxy-img",
		Logf: func(format string, args ...any) { logged = append(logged, fmt.Sprintf(format, args...)) }}
	out, exit, err := d.Run(context.Background(), t.TempDir(), PhaseAgent, []string{"agent"}, "ok")
	if err != nil || exit != 0 || out != "ok" {
		t.Errorf("out=%q exit=%d err=%v", out, exit, err)
	}
	if len(logged) != 1 || !strings.Contains(logged[0], "치우지 못함") {
		t.Errorf("알림 = %q", logged)
	}
}

func TestDockerSweep(t *testing.T) {
	log := fakeDocker(t)
	if err := (Docker{}).Sweep(context.Background()); err != nil {
		t.Errorf("Owner 없음: %v", err)
	}
	if got := calls(t, log); len(got) != 0 {
		t.Errorf("Owner가 없으면 아무것도 지우지 않아야 함: %q", got)
	}

	if err := (Docker{Owner: "o1"}).Sweep(context.Background()); err != nil {
		t.Fatal(err)
	}
	// ps가 한 줄에 낸 "c1 c2"는 컨테이너 ID 두 개로 나뉘어 rm에 따로 넘어가야 한다
	want := [][]string{
		{"ps", "-aq", "--filter", "label=factory.owner=o1"},
		{"rm", "-f", "c1", "c2"},
		{"network", "ls", "-q", "--filter", "label=factory.owner=o1"},
		{"network", "rm", "n1"},
	}
	if got := calls(t, log); !sameCalls(got, want) {
		t.Errorf("docker 호출 = %q\n기대 %q", got, want)
	}

	for _, fail := range []string{"ps", "rm"} {
		t.Setenv("FAKE_DOCKER_FAIL", fail)
		if err := (Docker{Owner: "o1"}).Sweep(context.Background()); err == nil || !strings.Contains(err.Error(), "docker "+fail) {
			t.Errorf("%s 실패: %v", fail, err)
		}
	}
}

// 검증 단계 컨테이너에만 오프라인 환경변수가 들어간다.
func TestDockerArgs_OfflineOnlyInVerify(t *testing.T) {
	d := Docker{Image: "img"}
	for phase, want := range map[Phase]bool{PhaseVerify: true, PhaseSetup: false, PhaseAgent: false} {
		args := d.Args("n", "/w/tree", phase, []string{"x"}, nil)
		for _, kv := range OfflineEnv {
			if hasRun(args, "-e", kv) != want {
				t.Errorf("단계 %d: %s 있음=%v, 기대 %v", phase, kv, !want, want)
			}
		}
	}
}
