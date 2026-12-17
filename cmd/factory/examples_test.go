package main

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// examples/의 프로젝트 설정은 자리표시(<계정>)만 채우면 설정 검증을 그대로 통과해야 한다.
// 설정 항목의 이름이나 검증 규칙이 바뀌어 예시가 낡으면 여기서 드러난다.
func TestExamples(t *testing.T) {
	t.Setenv(tokenEnv, "tok")
	t.Setenv("DIGEST_WEBHOOK", "https://example.com/hook")
	sets, err := filepath.Glob(filepath.Join("..", "..", "examples", "*", "digest.yaml"))
	if err != nil || len(sets) == 0 {
		t.Fatalf("examples 아래에 digest.yaml이 든 폴더가 없습니다 (오류 %v)", err)
	}
	for _, digestPath := range sets {
		var d digestConfig
		if err := readYAML(digestPath, &d); err != nil {
			t.Error(err)
		} else if _, err := buildNotifier(d.Notifier, filepath.Join(t.TempDir(), "digest.log")); err != nil {
			t.Errorf("%s: %v", digestPath, err)
		}
		projects, err := filepath.Glob(filepath.Join(filepath.Dir(digestPath), "*", "factory.yaml"))
		if err != nil || len(projects) == 0 {
			t.Fatalf("%s 옆에 프로젝트 설정이 없습니다 (오류 %v)", digestPath, err)
		}
		for _, path := range projects {
			raw, err := os.ReadFile(path)
			if err != nil {
				t.Fatal(err)
			}
			if !strings.Contains(string(raw), "<계정>") {
				t.Errorf("%s: 계정 자리표시 <계정>이 없습니다", path)
			}
			filled := writeConfig(t, strings.ReplaceAll(string(raw), "<계정>", "me"))
			_, deps, _, err := openProject(filled, "")
			if err != nil {
				t.Errorf("%s: %v", path, err)
				continue
			}
			if err := deps.Journal.Close(); err != nil {
				t.Error(err)
			}
		}
	}
}

// 예시의 Docker 주석은 사람이 그 안내대로 고치면 설정 검증을 통과해야 한다.
// host 쪽 sandbox·agent와 second_reviewer를 지우고 주석을 푼 설정을 만들어 본다.
// 두 번째 리뷰어(codex)가 예시에 들어온 뒤 주석이 낡아 설정 오류가 난 적이 있다.
func TestExamples_DockerVariant(t *testing.T) {
	t.Setenv(tokenEnv, "tok")
	t.Setenv(oauthTokenEnv, "oauth-token-for-test")
	paths, err := filepath.Glob(filepath.Join("..", "..", "examples", "*", "*", "factory.yaml"))
	if err != nil || len(paths) == 0 {
		t.Fatalf("예시 프로젝트 설정이 없습니다 (오류 %v)", err)
	}
	for _, path := range paths {
		raw, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		text := strings.ReplaceAll(string(raw), "<계정>", "me")
		if !strings.Contains(text, "# sandbox:") {
			continue // Docker 주석이 없는 예시
		}
		if strings.Contains(text, "\nsecond_reviewer:") && !strings.Contains(text, "second_reviewer도 지운다") {
			t.Errorf("%s: Docker 주석이 second_reviewer를 지우라고 말하지 않습니다", path)
		}
		var out []string
		skip := false
		for _, line := range strings.Split(text, "\n") {
			switch {
			case line == "sandbox: {kind: host}":
				continue
			case line == "agent:" || line == "second_reviewer:":
				skip = true
				continue
			case skip && strings.HasPrefix(line, "  "):
				continue
			}
			skip = false
			for _, p := range []string{"# sandbox:", "# agent:", "#   "} {
				if strings.HasPrefix(line, p) {
					line = strings.TrimPrefix(line, "# ")
					break
				}
			}
			out = append(out, line)
		}
		docker := strings.Join(out, "\n")
		if !strings.Contains(docker, "\n  kind: docker") {
			t.Errorf("%s: 주석을 풀어도 docker 방식이 되지 않습니다:\n%s", path, docker)
			continue
		}
		_, deps, _, err := openProject(writeConfig(t, docker), "")
		if err != nil {
			t.Errorf("%s의 Docker 주석을 푼 설정: %v", path, err)
			continue
		}
		if err := deps.Journal.Close(); err != nil {
			t.Error(err)
		}
	}
}
