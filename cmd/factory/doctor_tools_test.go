package main

import (
	"bytes"
	"context"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/runner"
)

func TestCommandNames(t *testing.T) {
	cases := []struct {
		script string
		want   []string
	}{
		{"go test ./...", []string{"go"}},
		{`test -z "$(gofmt -l .)"`, []string{"gofmt"}},
		{`test -z "$("$(go env GOROOT)/bin/gofmt" -l . | tee /dev/stderr)"`, []string{"go", "tee"}},
		{"golangci-lint run ./... 2>&1 | tee lint.log", []string{"golangci-lint", "tee"}},
		{"CGO_ENABLED=0 go build ./...", []string{"go"}},
		{"python3 -m unittest discover -s tests", []string{"python3"}},
		{"grep -E 'a|b; c' x.txt", []string{"grep"}},
		{"./gradlew --no-daemon test", nil},
		{"if command -v npm; then npm ci; fi", []string{"npm"}},
		{"cd web && pnpm install --frozen-lockfile", []string{"pnpm"}},
		{"! grep -q TODO main.go", []string{"grep"}},
		{"go vet ./... && go test ./...", []string{"go"}},
		{"for f in a b; do shellcheck $f; done", []string{"shellcheck"}},
		{"`which node` --version", []string{"which"}},
		{"$GO test ./...", nil},
		// 2026-12-18 QA에서 doctor를 잘못 실패시킨 글. 전에는 ], integration, line, #, 1 같은 낱말을 명령으로 읽었다.
		{`[ -z "$(gofmt -l .)" ]`, []string{"gofmt"}},
		{`[ -n "$(git status --short)" ] && exit 1`, []string{"git"}},
		{`GOFLAGS="-tags integration" go test ./...`, []string{"go"}},
		{`FOO="a b" go test`, []string{"go"}},
		{"cat <<EOF\nline one\nEOF", []string{"cat"}},
		{"python3 - <<'PY'\nimport os\nprint(1)\nPY", []string{"python3"}},
		{"# 주석만\ngo test", []string{"go"}},
		{"go test ./... # see https://x; docs", []string{"go"}},
		{"echo $(( 1 + 2 ))", nil},
		{"x=$((1+2)); mytool $x", []string{"mytool"}},
		{"f() { go test; }; f", []string{"go"}},
		{"function foo { go test; }; foo", []string{"go"}},
		{"npm run \\\n  build", []string{"npm"}},
		{`echo "a)b" && go test`, []string{"go"}},
		{`echo a\;b && go test`, []string{"go"}},
		{"[[ -f go.mod ]] && go build", []string{"go"}},
		// 감싸개 뒤의 실제 도구를 본다.
		{"env FOO=1 go test", []string{"go"}},
		{"timeout 10 go test", []string{"go"}},
		{"timeout -k 5 10m golangci-lint run", []string{"golangci-lint"}},
		{"nice -n 5 go test", []string{"go"}},
		{"time -p go test", []string{"go"}},
		{"command -v golangci-lint >/dev/null || exit 0", nil},
		// 2026-12-18 2차 QA. 값을 받는 옵션의 값, 셸이 바꿔 읽는 낱말을 명령으로 읽었다.
		{"env -u FOO go test", []string{"go"}},
		{"env -C dir go test", []string{"go"}},
		{"exec -a name go test", []string{"go"}},
		{`\go test`, nil},
		{"{go,make} x", nil},
		// bash 파서는 (( 를 산술식으로 읽어 실패한다. POSIX로 먼저 읽는다.
		{"((cd /tmp && pwd); echo done)", nil},
		{"go test ./... && ((cd a; make) || true)", []string{"go", "make"}},
		// bash 문법도 이름은 뽑는다(알림은 shellNote).
		{"[[ -f go.mod ]] && go build", []string{"go"}},
		// 파서가 읽지 못하는 글은 판단하지 않는다.
		{"if then fi (", nil},
	}
	for _, c := range cases {
		if got := commandNames(c.script); !slices.Equal(got, c.want) {
			t.Errorf("commandNames(%q) = %q, 기대 %q", c.script, got, c.want)
		}
	}
}

// doctor는 대상 레포 .factory.yaml의 준비·검증·점검 명령이 부르는 도구가 실행 환경에 없으면 실패로 센다.
// 2026-12-18 실제 운영에서 golangci-lint가 PATH에 없어 일감이 시도 3회를 다 쓰고 멈췄다.
func TestDoctor_ChecksTargetRepoCommands(t *testing.T) {
	t.Setenv("GIT_CONFIG_GLOBAL", os.DevNull)
	t.Setenv("GIT_CONFIG_SYSTEM", os.DevNull)
	origin := filepath.Join(t.TempDir(), "app")
	if err := os.MkdirAll(origin, 0o755); err != nil {
		t.Fatal(err)
	}
	gitIn(t, origin, "init", "-q", "-b", "main")
	yaml := "setup:\n  - sh -c true\nverify:\n  - test -z \"$(sf-no-such-formatter -l .)\"\n  - sh -c true 2>&1 | cat\n" +
		"checks:\n  - name: 점검\n    run: sf-no-such-checker run\n"
	if err := os.WriteFile(filepath.Join(origin, ".factory.yaml"), []byte(yaml), 0o644); err != nil {
		t.Fatal(err)
	}
	gitIn(t, origin, "add", "-A")
	gitIn(t, origin, "commit", "-q", "-m", "seed")

	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\nrepo:\n  url: "+origin+"\n  base: main\n"+
		"tracker:\n  kind: localmd\npublisher:\n  kind: local\nnotifier:\n  kind: log\nagent:\n  command: [\"true\"]\n"))
	if err != nil {
		t.Fatal(err)
	}
	d, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	var out bytes.Buffer
	if err := doctor(context.Background(), &out, cfg, d, t.TempDir()); err == nil {
		t.Errorf("없는 도구가 있는데 doctor가 통과함:\n%s", out.String())
	}
	want := "실패\t대상 레포 명령 sh, sf-no-such-formatter, cat, sf-no-such-checker\t실행 환경에 없습니다: sf-no-such-formatter, sf-no-such-checker"
	if !strings.Contains(out.String(), want) {
		t.Errorf("doctor 출력에 %q가 없음:\n%s", want, out.String())
	}
	if !strings.Contains(out.String(), "통과\t대상 레포의 .factory.yaml") {
		t.Errorf("설정 확인 줄이 없음:\n%s", out.String())
	}
}

// exitRunner는 어떤 명령이든 정한 종료 코드와 출력으로 끝내는 실행 환경이다.
type exitRunner struct {
	exit int
	out  string
}

func (e exitRunner) Run(context.Context, string, runner.Phase, []string, string) (string, int, error) {
	return e.out, e.exit, nil
}

// 실행 환경이 작업 폴더에 쓰지 못하면 doctor가 실패로 센다. 쓸 수 있으면 통과다.
// 도구를 확인하지 못한 글과 dash에서 실패할 수 있는 글은 doctor가 알린다. 실패로 세지는 않는다.
func TestShellNote(t *testing.T) {
	for script, want := range map[string]string{
		"go test ./...":                 "",
		"((cd /tmp && pwd); echo done)": "",
		"[[ -f go.mod ]] && go build":   "bash 문법이라",
		"x=$((cd /; pwd)); go test":     "읽지 못해",
	} {
		got := shellNote(script)
		if want == "" && got != "" || want != "" && !strings.Contains(got, want) {
			t.Errorf("shellNote(%q) = %q, 기대 %q", script, got, want)
		}
	}
}

func TestWorkDirWritable(t *testing.T) {
	state := t.TempDir()
	if err := workDirWritable(context.Background(), exitRunner{exit: 1, out: "touch: cannot touch '.factory-doctor': Permission denied\n"}, state); err == nil ||
		!strings.Contains(err.Error(), "파일을 쓰지 못합니다") || !strings.Contains(err.Error(), "Permission denied") {
		t.Errorf("쓰지 못하는 환경: 오류 = %v", err)
	}
	if err := workDirWritable(context.Background(), runner.Host{}, state); err != nil {
		t.Errorf("이 컴퓨터에서 바로: 오류 = %v", err)
	}
	if entries, _ := os.ReadDir(state); len(entries) != 0 {
		t.Errorf("확인용 폴더를 치우지 않음: %v", entries)
	}
}

func TestDoctor_ChecksSpecCheckCommand(t *testing.T) {
	missing := filepath.Join(t.TempDir(), "none")
	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\nrepo:\n  url: "+missing+"\n  base: main\n"+
		"tracker:\n  kind: localmd\npublisher:\n  kind: local\nnotifier:\n  kind: log\nagent:\n  command: [\"true\"]\n"+
		"spec_check:\n  command: [sf-no-such-spec-checker]\n"))
	if err != nil {
		t.Fatal(err)
	}
	d, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	if d.SpecChecker == nil || d.ShadowMerge {
		t.Errorf("SpecChecker = %v, ShadowMerge = %v", d.SpecChecker, d.ShadowMerge)
	}
	var out bytes.Buffer
	_ = doctor(context.Background(), &out, cfg, d, t.TempDir())
	if !strings.Contains(out.String(), "실패\t명령 sf-no-such-spec-checker") {
		t.Errorf("doctor 출력에 명세 검사 명령 확인이 없음:\n%s", out.String())
	}
}
