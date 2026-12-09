package state

import (
	"path/filepath"
	"testing"
)

func TestFile_FirstTime(t *testing.T) {
	f := File{Path: filepath.Join(t.TempDir(), "sub", "state.json")}
	steps := []struct {
		id, reason string
		want       bool
	}{
		{"T-1", "사유 A", true},
		{"T-1", "사유 A", false},
		{"T-2", "사유 A", true},
		{"T-1", "사유 B", true},
		{"T-1", "사유 B", false},
	}
	for i, s := range steps {
		got, err := f.FirstTime(s.id, s.reason)
		if err != nil || got != s.want {
			t.Errorf("%d번째 FirstTime(%s, %s) = %v, %v", i, s.id, s.reason, got, err)
		}
	}
}
