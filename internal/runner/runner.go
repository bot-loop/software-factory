// Package runner는 준비·에이전트·검증 명령을 어디서 실행할지 정한다: 이 컴퓨터에서 그대로, 또는 컨테이너 안에서.
package runner

import (
	"bytes"
	"context"
	"crypto/rand"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"time"
)

// Phase는 명령의 단계다. 단계마다 네트워크와 넘기는 환경변수가 다르다.
type Phase int

const (
	PhaseSetup  Phase = iota // 의존성 받기. 네트워크 열림, 비밀값 없음
	PhaseAgent               // 에이전트. 네트워크는 설정대로, 정해 둔 환경변수만
	PhaseVerify              // 검증. 네트워크 닫힘, 비밀값 없음
)

// OfflineEnv는 검증 단계에 넣는 환경변수다. 언어 도구가 빠진 의존성이나 툴체인을 네트워크로 받으려 하지 않고 바로 실패하게 한다.
// 의존성은 준비 단계에서만 받는다. Docker는 검증 단계의 네트워크가 이미 닫혀 있어 실패 문구가 분명해지는 효과다.
var OfflineEnv = []string{"GOTOOLCHAIN=local", "GOPROXY=off", "CARGO_NET_OFFLINE=true", "npm_config_offline=true", "PIP_NO_INDEX=1"}

// Runner는 dir에서 명령을 실행한다. 명령이 0이 아닌 코드로 끝난 것은 오류가 아니라 exit로 알린다.
type Runner interface {
	Run(ctx context.Context, dir string, phase Phase, argv []string, stdin string) (output string, exit int, err error)
}

func run(cmd *exec.Cmd, stdin string) (string, int, error) {
	cmd.Stdin = strings.NewReader(stdin)
	var buf bytes.Buffer
	cmd.Stdout, cmd.Stderr = &buf, &buf
	err := cmd.Run()
	var exitErr *exec.ExitError
	switch {
	case err == nil:
		return buf.String(), 0, nil
	case errors.As(err, &exitErr):
		return buf.String(), exitErr.ExitCode(), nil
	default:
		return buf.String(), -1, err
	}
}

// Host는 격리 없이 이 컴퓨터에서 실행한다. 이 프로세스의 환경변수에서 Drop에 적은 이름만 빼고 넘긴다.
// 에이전트 단계는 AgentKeep에 적은 이름을 지우지 않는다.
// 명령은 이 컴퓨터 사용자 권한으로 돌아서 같은 사용자의 비밀값을 막지 못한다: 이 프로세스가 시작할 때 받은 환경(ps -E, /proc/<pid>/environ.
// os.Unsetenv로 지워도 보인다), 파일 시스템, 로그인 정보(키체인, gh 로그인)를 읽을 수 있다.
// 이름 지우기는 테스트가 환경변수를 찍거나 로그에 남기는 식으로 실수로 새는 경우를 줄이는 장치다.
type Host struct {
	Drop      []string // 자식 프로세스에 넘기지 않을 환경변수 이름
	AgentKeep []string // Drop에 있어도 에이전트 단계에는 넘길 이름
	// Offline이면 검증 단계에 OfflineEnv를 넣는다. host는 네트워크를 막지 못해, 검증 명령이 의존성을 받아 통과하는 일을 이것으로 줄인다
	Offline bool
}

func (h Host) Run(ctx context.Context, dir string, phase Phase, argv []string, stdin string) (string, int, error) {
	if len(argv) == 0 {
		return "", -1, errors.New("실행할 명령이 비어 있습니다")
	}
	cmd := exec.CommandContext(ctx, argv[0], argv[1:]...)
	cmd.Dir = dir
	if len(h.Drop) > 0 || (h.Offline && phase == PhaseVerify) {
		cmd.Env = h.env(phase)
	}
	cmd.WaitDelay = killWait // 죽인 명령의 자식이 출력을 쥐고 있어도 기다리다 멈추지 않게 한다
	out, exit, err := run(cmd, stdin)
	if ctx.Err() != nil { // 멈춰서 죽인 명령을 "명령이 실패로 끝남"으로 읽지 않게 한다
		return out, -1, ctx.Err()
	}
	return out, exit, err
}

// env는 이 프로세스의 환경변수에서 phase에 넘기지 않을 이름을 뺀 목록이다. Offline이면 검증 단계에 OfflineEnv를 덮어 넣는다.
func (h Host) env(phase Phase) []string {
	offline := h.Offline && phase == PhaseVerify
	out := []string{} // nil이면 exec가 이 프로세스의 환경을 그대로 넘긴다
	for _, kv := range os.Environ() {
		name, _, _ := strings.Cut(kv, "=")
		if slices.Contains(h.Drop, name) && (phase != PhaseAgent || !slices.Contains(h.AgentKeep, name)) {
			continue
		}
		if offline && slices.ContainsFunc(OfflineEnv, func(o string) bool { return strings.HasPrefix(o, name+"=") }) {
			continue // 사용자가 GOPROXY 등을 따로 적어 두었어도 검증 단계에서는 끈다
		}
		out = append(out, kv)
	}
	if offline {
		out = append(out, OfflineEnv...)
	}
	return out
}

// Docker는 명령마다 새 컨테이너에서 실행한다. dir만 /work로 보이고, 이 컴퓨터의 다른 파일과 환경변수는 보이지 않는다.
type Docker struct {
	Image        string
	Memory       string   // 예: 4g
	CPUs         string   // 예: 2
	AgentNetwork bool     // 에이전트 단계에 네트워크를 전부 열지
	AgentEnv     []string // 에이전트 단계에만 넘길 환경변수 이름 (값은 이 프로세스에서 읽음)
	// AgentAllow가 있으면 에이전트 단계는 바깥과 끊긴 네트워크에서 돌고, 프록시를 거쳐 이 호스트들의 443 포트로만 나간다.
	AgentAllow []string
	ProxyImage string // images/proxy로 만든 이미지
	// Owner가 있으면 만드는 컨테이너와 네트워크에 표를 붙인다. Sweep이 이 표로 죽은 실행이 남긴 것을 찾는다.
	Owner string
	// Logf는 치우지 못한 프록시·네트워크를 알린다. nil이면 알리지 않는다.
	Logf func(format string, args ...any)
}

// egress는 에이전트 컨테이너 하나를 위해 잠깐 만드는 네트워크와 프록시다.
type egress struct {
	network string
	proxy   string
}

const proxyPort = "8888"

const ownerLabel = "factory.owner"

func (d Docker) label() []string {
	if d.Owner == "" {
		return nil
	}
	return []string{"--label", ownerLabel + "=" + d.Owner}
}

// Sweep은 같은 Owner로 만든 컨테이너와 네트워크를 지운다. 받을 수 없는 신호로 죽은 실행이 남긴 것을 치운다.
// 같은 Owner의 실행이 돌고 있지 않을 때만 부른다.
func (d Docker) Sweep(ctx context.Context) error {
	if d.Owner == "" {
		return nil
	}
	filter := "label=" + ownerLabel + "=" + d.Owner
	for _, kind := range []struct{ list, remove []string }{
		{[]string{"ps", "-aq", "--filter", filter}, []string{"rm", "-f"}},
		{[]string{"network", "ls", "-q", "--filter", filter}, []string{"network", "rm"}},
	} {
		out, err := exec.CommandContext(ctx, "docker", kind.list...).Output()
		if err != nil {
			return fmt.Errorf("docker %s: %w", strings.Join(kind.list, " "), err)
		}
		if ids := strings.Fields(string(out)); len(ids) > 0 {
			if err := docker(ctx, append(kind.remove, ids...)...); err != nil {
				return err
			}
		}
	}
	return nil
}

func docker(ctx context.Context, args ...string) error {
	out, err := exec.CommandContext(ctx, "docker", args...).CombinedOutput()
	if err != nil {
		return fmt.Errorf("docker %s: %w: %s", strings.Join(args, " "), err, strings.TrimSpace(string(out)))
	}
	return nil
}

// openEgress는 바깥과 끊긴 네트워크를 만들고, 바깥과 그 네트워크에 모두 붙은 프록시를 띄운다.
// 돌려주는 close는 ctx가 끊긴 뒤에도 둘을 치운다.
func (d Docker) openEgress(ctx context.Context) (*egress, func() error, error) {
	id := strings.ToLower(rand.Text())
	e := &egress{network: "factory-net-" + id, proxy: "factory-proxy-" + id}
	closeAll := func() error {
		bg := context.WithoutCancel(ctx)
		return errors.Join(docker(bg, "rm", "-f", e.proxy), docker(bg, "network", "rm", e.network))
	}
	steps := [][]string{
		append(append([]string{"network", "create", "--internal"}, d.label()...), e.network),
		append(append([]string{"run", "-d", "--name", e.proxy, "--cap-drop", "ALL", "--security-opt", "no-new-privileges"}, d.label()...),
			"-e", "ALLOW="+strings.Join(d.AgentAllow, ","), d.ProxyImage),
		{"network", "connect", e.network, e.proxy},
	}
	for _, step := range steps {
		if err := docker(ctx, step...); err != nil {
			return nil, nil, errors.Join(err, closeAll())
		}
	}
	deadline := time.Now().Add(killWait)
	for docker(ctx, "exec", e.proxy, "nc", "-z", "127.0.0.1", proxyPort) != nil {
		if time.Now().After(deadline) || ctx.Err() != nil {
			return nil, nil, errors.Join(errors.New("프록시가 뜨지 않았습니다"), closeAll())
		}
		time.Sleep(200 * time.Millisecond)
	}
	return e, closeAll, nil
}

const (
	killWait      = 10 * time.Second
	containerWork = "/work"
	containerHome = "/home/agent"
)

// Args는 docker 명령의 인자를 만든다. 환경변수는 이름만 넘겨 값이 명령줄에 남지 않게 한다.
// via가 있으면 그 네트워크에 붙이고 프록시 주소를 환경변수로 준다.
func (d Docker) Args(name, dir string, phase Phase, argv []string, via *egress) []string {
	network := "none"
	switch {
	case via != nil:
		network = via.network
	case phase == PhaseSetup || (phase == PhaseAgent && d.AgentNetwork):
		network = "bridge"
	}
	args := []string{
		"run", "--rm", "-i", "--name", name,
		"--network", network,
		"--cap-drop", "ALL",
		"--security-opt", "no-new-privileges",
		"--pids-limit", "1024",
		"--user", strconv.Itoa(os.Getuid()) + ":" + strconv.Itoa(os.Getgid()),
		"-v", dir + ":" + containerWork,
		"-v", HomeDir(dir) + ":" + containerHome,
		"-w", containerWork,
		"-e", "HOME=" + containerHome,
	}
	args = append(args, d.label()...)
	if d.Memory != "" {
		args = append(args, "--memory", d.Memory)
	}
	if d.CPUs != "" {
		args = append(args, "--cpus", d.CPUs)
	}
	if phase == PhaseAgent {
		for _, name := range d.AgentEnv {
			args = append(args, "-e", name)
		}
	}
	if phase == PhaseVerify {
		for _, kv := range OfflineEnv {
			args = append(args, "-e", kv)
		}
	}
	if via != nil {
		proxy := "http://" + via.proxy + ":" + proxyPort
		for _, name := range []string{"HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy"} {
			args = append(args, "-e", name+"="+proxy)
		}
	}
	args = append(args, d.Image)
	return append(args, argv...)
}

// HomeDir는 dir에서 도는 컨테이너의 HOME으로 쓸 폴더다. 준비 단계에서 받은 의존성 캐시가 여기 남는다.
func HomeDir(dir string) string {
	return filepath.Clean(dir) + ".home"
}

func (d Docker) Run(ctx context.Context, dir string, phase Phase, argv []string, stdin string) (string, int, error) {
	if len(argv) == 0 {
		return "", -1, errors.New("실행할 명령이 비어 있습니다")
	}
	if d.Image == "" {
		return "", -1, errors.New("컨테이너 이미지가 정해지지 않았습니다")
	}
	if err := os.MkdirAll(HomeDir(dir), 0o755); err != nil {
		return "", -1, err
	}
	var via *egress
	if phase == PhaseAgent && len(d.AgentAllow) > 0 {
		e, closeEgress, err := d.openEgress(ctx)
		if err != nil {
			return "", -1, fmt.Errorf("에이전트 네트워크 준비: %w", err)
		}
		defer func() {
			if err := closeEgress(); err != nil && d.Logf != nil {
				d.Logf("에이전트 네트워크를 치우지 못함: %v", err)
			}
		}()
		via = e
	}
	name := "factory-" + rand.Text()
	cmd := exec.CommandContext(ctx, "docker", d.Args(name, dir, phase, argv, via)...)
	// docker 명령만 죽이면 컨테이너는 계속 돈다. 멈출 때는 컨테이너를 직접 끝낸다.
	cmd.Cancel = func() error {
		killErr := exec.Command("docker", "kill", name).Run()
		return errors.Join(killErr, cmd.Process.Kill())
	}
	cmd.WaitDelay = killWait
	out, exit, err := run(cmd, stdin)
	if ctx.Err() != nil {
		// kill 직후에는 --rm이 컨테이너를 아직 지우지 못했을 수 있다. 붙어 있던 네트워크를 지울 수 있게 기다려서 없앤다.
		// 이미 지워졌으면 이 명령은 실패하고, 그것은 문제가 아니다.
		_ = exec.Command("docker", "rm", "-f", name).Run()
		return out, -1, ctx.Err()
	}
	if err == nil && exit == 125 { // docker 자체의 실패 (이미지 없음, 데몬 꺼짐 등)
		return out, exit, fmt.Errorf("docker run 실패: %s", strings.TrimSpace(out))
	}
	return out, exit, err
}
