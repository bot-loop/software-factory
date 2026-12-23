package main

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"gopkg.in/yaml.v3"
)

// 이 파일은 이 저장소의 설정과 문서가 서로 맞는지 본다.

func readRepo(t *testing.T, name string) []byte {
	t.Helper()
	raw, err := os.ReadFile(filepath.Join("..", "..", "..", filepath.FromSlash(name)))
	if err != nil {
		t.Fatal(err)
	}
	return raw
}

// .factory.yaml의 verify는 CI check 작업의 검사를 은퇴 검색만 빼고 빠짐없이 돌린다.
// 은퇴 검색은 git 저장소가 있어야 도는데 factory의 검증 폴더에는 .git이 없다. verify에 넣으면 아래 개수 비교가 실패한다.
func TestVerify_CoversCICheckJob(t *testing.T) {
	var ci struct {
		Jobs map[string]struct {
			Steps []struct{ Uses, Run string }
		}
	}
	var target struct{ Verify []string }
	if err := yaml.Unmarshal(readRepo(t, ".github/workflows/ci.yml"), &ci); err != nil {
		t.Fatal(err)
	}
	if err := yaml.Unmarshal(readRepo(t, ".factory.yaml"), &target); err != nil {
		t.Fatal(err)
	}
	checks := 0
	for _, s := range ci.Jobs["check"].Steps {
		want := s.Run
		action, _, _ := strings.Cut(s.Uses, "@")
		switch action {
		case "actions/checkout", "actions/setup-go":
			continue
		case "golangci/golangci-lint-action":
			want = "golangci-lint run ./..."
		case "":
		default:
			t.Errorf("모르는 CI 단계 %q. 검사면 verify와 이 테스트에 더한다", s.Uses)
			continue
		}
		if want == "go run ./checks/retired scan" {
			continue
		}
		// verify의 gofmt는 PATH가 아니라 go가 고른 도구 모음의 것을 쓴다(.factory.yaml 주석)
		if want == `test -z "$(gofmt -l .)"` {
			want = `test -z "$("$(go env GOROOT)/bin/gofmt" -l . | tee /dev/stderr)"`
		}
		checks++
		if !slices.Contains(target.Verify, want) {
			t.Errorf("CI의 %q가 verify에 없음", want)
		}
	}
	if checks != len(target.Verify) {
		t.Errorf("CI check의 검사 %d개, verify %d개", checks, len(target.Verify))
	}
}

// SPEC.md의 셸 예시는 표시해 실행한다.
func TestSpecExamples_AreMarked(t *testing.T) {
	for _, b := range parseDocument("SPEC.md", string(readRepo(t, "SPEC.md"))).blocks {
		if b.lang == "sh" && !b.marked {
			t.Errorf("SPEC.md:%d의 sh 블록에 %s 표시가 없음", b.no, runMarker)
		}
	}
}
