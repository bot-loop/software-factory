package main

import (
	"bytes"
	"os"
	"path/filepath"
	"testing"
	"time"

	"software-factory/internal/core"
	"software-factory/internal/journal"
)

// clean은 결말이 난 일감의 작업 폴더만 지우고 지운 것을 한 줄씩 찍는다.
func TestRunProject_Clean(t *testing.T) {
	path := writeConfig(t, "sandbox:\n  kind: host\n"+validRest)
	dir := filepath.Join(filepath.Dir(path), ".factory")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	j, err := journal.Open(filepath.Join(dir, "journal.db"))
	if err != nil {
		t.Fatal(err)
	}
	at := time.Now()
	for _, id := range []string{"T-1", "T-2"} {
		run, err := j.Start(id, id, false, at)
		if err == nil {
			err = j.Finish(run, core.OutcomePublished, 1, "", "", at)
		}
		if err != nil {
			t.Fatal(err)
		}
		if err := os.MkdirAll(filepath.Join(dir, "work", id, "repo"), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	if err := j.Settle("T-1", core.ReviewMerged, "", at); err != nil {
		t.Fatal(err)
	}
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}

	var out bytes.Buffer
	if err := runProject(t.Context(), path, []string{"clean"}, &out, ""); err != nil {
		t.Fatalf("clean 오류: %v", err)
	}
	if got, want := out.String(), "지움\tT-1\n"; got != want {
		t.Errorf("출력 = %q, 기대 %q", got, want)
	}
	if _, err := os.Stat(filepath.Join(dir, "work", "T-2")); err != nil {
		t.Errorf("검토 대기 일감의 폴더가 없어졌습니다: %v", err)
	}

	out.Reset()
	if err := runProject(t.Context(), path, []string{"clean"}, &out, ""); err != nil {
		t.Fatalf("두 번째 clean 오류: %v", err)
	}
	if got, want := out.String(), "지울 작업 폴더가 없습니다\n"; got != want {
		t.Errorf("두 번째 출력 = %q, 기대 %q", got, want)
	}
}

// min_free_mb는 0 이상이고 바이트로 바뀌어 들어간다.
func TestBuild_MinFreeMB(t *testing.T) {
	for limits, want := range map[string]uint64{"": 0, "limits: {min_free_mb: 5000}\n": 5000 << 20} {
		cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+limits+validRest))
		if err != nil {
			t.Fatal(err)
		}
		if err := os.MkdirAll(stateDir(cfg, root), 0o755); err != nil {
			t.Fatal(err)
		}
		deps, err := build(cfg, root, nil, "")
		if err != nil {
			t.Fatal(err)
		}
		if deps.MinFreeBytes != want || deps.FreeBytes == nil {
			t.Errorf("%q: MinFreeBytes = %d, 기대 %d, FreeBytes 있음 = %v", limits, deps.MinFreeBytes, want, deps.FreeBytes != nil)
		}
		if free, err := deps.FreeBytes(); err != nil || free == 0 {
			t.Errorf("%q: 남은 공간 = %d, 오류 = %v", limits, free, err)
		}
	}
	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\nlimits: {min_free_mb: -1}\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	if _, err := build(cfg, root, nil, ""); err == nil {
		t.Error("min_free_mb가 음수인데 오류가 없습니다")
	}
}
