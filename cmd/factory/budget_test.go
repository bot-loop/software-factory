package main

import (
	"strings"
	"testing"
)

func TestBuild_MaxCost(t *testing.T) {
	for limits, want := range map[string]int64{"": 0, "limits: {max_cost_usd: 1.5}\n": 1_500_000, "limits: {max_cost_usd: -1}\n": -1} {
		cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+limits+validRest))
		if err != nil {
			t.Fatal(err)
		}
		deps, err := build(cfg, root, nil, "")
		if want < 0 {
			if err == nil || !strings.Contains(err.Error(), "limits.max_cost_usd") {
				t.Errorf("%q: 오류 = %v", limits, err)
			}
			continue
		}
		if err != nil || deps.MaxCostMicros != want {
			t.Errorf("%q: 상한 = %d, 오류 = %v", limits, deps.MaxCostMicros, err)
		}
	}
}
