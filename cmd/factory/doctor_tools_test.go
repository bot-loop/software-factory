package main

import (
	"bytes"
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/runner"
)

// shellRow는 testdata/shellnames의 표 한 줄이다. Rust 크레이트 shellnames의 대조 시험이 같은 표를 읽는다.
type shellRow struct {
	Script string   `json:"script"`
	Names  []string `json:"names"`
	Note   string   `json:"note"`
	Memo   string   `json:"memo"`
}

func readShellRows(t *testing.T, name string) []shellRow {
	t.Helper()
	b, err := os.ReadFile(filepath.Join("..", "..", "testdata", "shellnames", name))
	if err != nil {
		t.Fatal(err)
	}
	var rows []shellRow
	if err := json.Unmarshal(b, &rows); err != nil {
		t.Fatalf("%s: %v", name, err)
	}
	return rows
}

func TestCommandNames(t *testing.T) {
	for _, name := range []string{"cases.json", "cases-more.json"} {
		for _, c := range readShellRows(t, name) {
			if got := commandNames(c.Script); !slices.Equal(got, c.Names) {
				t.Errorf("commandNames(%q) = %q, 기대 %q", c.Script, got, c.Names)
			}
			if _, note := parseShell(c.Script); note != c.Note {
				t.Errorf("parseShell(%q)의 갈래 = %q, 기대 %q", c.Script, note, c.Note)
			}
		}
	}
}

// Rust와 결과가 다른 글이다. Go 쪽 값을 굳힌다. Rust 쪽 값과 이유는 표와 docs/러스트-이전.md에 있다.
func TestCommandNames_DiffersFromRust(t *testing.T) {
	type diff struct {
		Script string   `json:"script"`
		Go     shellRow `json:"go"`
		Reason string   `json:"reason"`
	}
	b, err := os.ReadFile(filepath.Join("..", "..", "testdata", "shellnames", "differences.json"))
	if err != nil {
		t.Fatal(err)
	}
	var diffs []diff
	if err := json.Unmarshal(b, &diffs); err != nil {
		t.Fatal(err)
	}
	for _, d := range diffs {
		if got := commandNames(d.Script); !slices.Equal(got, d.Go.Names) {
			t.Errorf("commandNames(%q) = %q, 기대 %q", d.Script, got, d.Go.Names)
		}
		if _, note := parseShell(d.Script); note != d.Go.Note {
			t.Errorf("parseShell(%q)의 갈래 = %q, 기대 %q", d.Script, note, d.Go.Note)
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
