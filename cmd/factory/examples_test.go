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
