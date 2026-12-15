package main

import (
	"path/filepath"
	"strings"
	"testing"
)

func TestBuild_PromptMaxBytes(t *testing.T) {
	for record, want := range map[string]int{"": 0, "record: {prompt_max_bytes: 4096}\n": 4096, "record: {prompt_max_bytes: -1}\n": -1} {
		cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+record+validRest))
		if err != nil {
			t.Fatal(err)
		}
		deps, err := build(cfg, root, nil, "")
		if want < 0 {
			if err == nil || !strings.Contains(err.Error(), "record.prompt_max_bytes") {
				t.Errorf("%q: 오류 = %v", record, err)
			}
			continue
		}
		if err != nil || deps.PromptMaxBytes != want || deps.PromptDir != filepath.Join(stateDir(cfg, root), "prompts") {
			t.Errorf("%q: 상한 = %d, 폴더 = %q, 오류 = %v", record, deps.PromptMaxBytes, deps.PromptDir, err)
		}
	}
}
