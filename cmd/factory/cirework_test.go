package main

import (
	"strings"
	"testing"
)

func TestBuild_MaxCIReworks(t *testing.T) {
	for limits, want := range map[string]int{"": 0, "limits: {max_ci_reworks: 2}\n": 2, "limits: {max_ci_reworks: -1}\n": -1} {
		cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+limits+validRest))
		if err != nil {
			t.Fatal(err)
		}
		deps, err := build(cfg, root, nil, "")
		if want < 0 {
			if err == nil || !strings.Contains(err.Error(), "limits.max_ci_reworks") {
				t.Errorf("%q: 오류 = %v", limits, err)
			}
			continue
		}
		if err != nil || deps.MaxCIReworks != want {
			t.Errorf("%q: 상한 = %d, 오류 = %v", limits, deps.MaxCIReworks, err)
		}
	}
}
