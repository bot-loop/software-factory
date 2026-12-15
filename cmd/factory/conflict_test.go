package main

import (
	"strings"
	"testing"
)

func TestBuild_NotifyConflicts(t *testing.T) {
	for _, want := range []bool{false, true} {
		rest := validRest
		if want {
			rest = strings.Replace(validRest, "publisher:\n  kind: local\n", "publisher:\n  kind: local\n  notify_conflicts: true\n", 1)
		}
		cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+rest))
		if err != nil {
			t.Fatal(err)
		}
		deps, err := build(cfg, root, nil, "")
		if err != nil || deps.NotifyConflicts != want {
			t.Errorf("기대 %v: 켬 = %v, 오류 = %v", want, deps.NotifyConflicts, err)
		}
	}
}
