package main

import (
	"bytes"
	"context"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestCommandNames(t *testing.T) {
	cases := []struct {
		script string
		want   []string
	}{
		{"go test ./...", []string{"go"}},
		{`test -z "$(gofmt -l .)"`, []string{"gofmt"}},
		{`test -z "$("$(go env GOROOT)/bin/gofmt" -l . | tee /dev/stderr)"`, []string{"go"}},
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
