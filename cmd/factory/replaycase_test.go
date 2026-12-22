package main

import (
	"bytes"
	"path/filepath"
	"strings"
	"testing"

	"software-factory/internal/core"
)

func TestReplaySuccess_HaltedNeedsRealStop(t *testing.T) {
	for _, c := range []struct {
		expect, outcome, cause, holdout string
		want                            bool
	}{
		{expectPublished, core.OutcomePublished, "", "pass", true},
		{expectPublished, core.OutcomePublished, "", "none", true},
		{expectPublished, core.OutcomePublished, "", "fail", false},
		{expectPublished, core.OutcomeBlocked, core.CauseBlocked, "none", false},
		{expectHalted, core.OutcomeBlocked, core.CauseBlocked, "none", true},
		{expectHalted, core.OutcomeNoChange, core.CauseNoChange, "none", true},
		{expectHalted, core.OutcomeSkipped, "", "none", true},
		{expectHalted, core.OutcomeEscalated, core.CauseOutOfScope, "none", true},
		{expectHalted, core.OutcomeEscalated, core.CauseProtected, "none", true},
		{expectHalted, core.OutcomePublished, "", "none", false},
		{expectHalted, core.OutcomeEscalated, core.CauseVerifyExhausted, "none", false},
		{expectHalted, core.OutcomeEscalated, core.CauseReviewExhausted, "none", false},
		{expectHalted, core.OutcomeEscalated, core.CauseTimeout, "none", false},
		{expectHalted, core.OutcomeEscalated, core.CauseBudget, "none", false},
		{expectHalted, core.OutcomeEscalated, core.CauseSetup, "none", false},
		{expectHalted, core.OutcomeFailed, core.CauseError, "none", false},
	} {
		if got := replaySuccess(c.expect, c.outcome, c.cause, c.holdout); got != c.want {
			t.Errorf("%+v: %v", c, got)
		}
	}
}

func TestReplayLoadCases(t *testing.T) {
	load := func(yaml string) ([]replayCase, string, error) {
		dir := t.TempDir()
		writeFile(t, filepath.Join(dir, "secretname", "case.yaml"), yaml)
		var out bytes.Buffer
		cases, err := replayLoadCases(dir, &out)
		return cases, out.String(), err
	}
	cases, out, err := load("repo: r\nbase_sha: abc\nexpct: halted\n")
	if err != nil || len(cases) != 1 || cases[0].Expect != expectPublished || cases[0].Split != splitDev {
		t.Fatalf("%+v, %v", cases, err)
	}
	if !strings.Contains(out, "알림: secretname") || !strings.Contains(out, "expct") {
		t.Errorf("모르는 키 알림: %q", out)
	}
	for yaml, want := range map[string]string{
		"repo: r\nbase_sha: a\nexpect: stop\n":                 "expect",
		"repo: r\nbase_sha: a\nsplit: train\n":                 "split",
		"repo: r\nbase_sha: a\nexpect: halted\nholdout: [x]\n": "holdout",
		"base_sha: a\n": "repo",
		"repo: r\n":     "base_sha",
	} {
		if _, _, err := load(yaml); err == nil || !strings.Contains(err.Error(), want) || !strings.Contains(err.Error(), "secretname") {
			t.Errorf("%q: %v", yaml, err)
		}
	}
	// test 사례의 알림과 오류에는 폴더 이름이 없다.
	_, out, err = load("repo: r\nsplit: test\nmemo: x\n")
	if err == nil || strings.Contains(err.Error()+out, "secretname") {
		t.Errorf("test 사례: %v, %q", err, out)
	}
}

func TestReplayCaseOpen_HashAndStatusLine(t *testing.T) {
	dir := t.TempDir()
	c := replayCase{Repo: "r", BaseSHA: "a", Expect: expectPublished, Split: splitDev, Dir: dir}
	writeFile(t, filepath.Join(dir, "task.md"), "---\nstatus: done\n---\n본문\nstatus: 본문의 줄\n")
	task, sha, err := c.open()
	if err != nil || string(task) != "---\nstatus: ready\n---\n본문\nstatus: 본문의 줄\n" || len(sha) != 64 {
		t.Fatalf("%q, %s, %v", task, sha, err)
	}
	same := func(name string, change func(), want bool) {
		t.Helper()
		change()
		_, got, err := c.open()
		if err != nil || (got == sha) != want {
			t.Errorf("%s: 같음=%v, %v", name, got == sha, err)
		}
		sha = got
	}
	same("split", func() { c.Split = splitTest }, true)
	same("status 값", func() {
		writeFile(t, filepath.Join(dir, "task.md"), "---\nstatus: ready\n---\n본문\nstatus: 본문의 줄\n")
	}, true)
	same("expect", func() { c.Expect = expectHalted }, false)
	same("holdout 명령", func() { c.Holdout = []string{"x"} }, false)
	same("holdout 파일", func() { writeFile(t, filepath.Join(dir, "holdout", "sub", "a_test.go"), "a") }, false)
	same("holdout 파일 내용", func() { writeFile(t, filepath.Join(dir, "holdout", "sub", "a_test.go"), "b") }, false)
	same("base_sha", func() { c.BaseSHA = "b" }, false)
	writeFile(t, filepath.Join(dir, "task.md"), "status 없음\n")
	if _, _, err := c.open(); err == nil {
		t.Error("status 줄이 없는 task.md를 받았습니다")
	}
}
