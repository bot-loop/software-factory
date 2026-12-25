// Command github은 명령 대조의 GitHub 차례에서 Go의 poll을 한 번 돌린다.
// crates/factory/tests/scenarios.rs가 가짜 GitHub의 주소를 주고 부른다. factory 명령은 API 주소를 바꿀 수 없다.
//
//	github <프로젝트 폴더> <API 주소>
package main

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"time"

	"software-factory/internal/agent"
	"software-factory/internal/github"
	"software-factory/internal/journal"
	"software-factory/internal/localmd"
	"software-factory/internal/notify"
	"software-factory/internal/pipeline"
	"software-factory/internal/runner"
	"software-factory/internal/state"
)

func main() {
	if err := run(os.Args[1:]); err != nil {
		fmt.Fprintln(os.Stderr, "오류:", err)
		os.Exit(1)
	}
}

func run(args []string) (err error) {
	if len(args) != 2 {
		return errors.New("쓰는 법: github <프로젝트 폴더> <API 주소>")
	}
	dir, folder := args[0], filepath.Join(args[0], ".factory")
	if err := os.MkdirAll(folder, 0o755); err != nil {
		return err
	}
	j, err := journal.Open(filepath.Join(folder, "journal.db"))
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, j.Close()) }()
	host := runner.Host{}
	client := &github.Client{BaseURL: args[1], Owner: "o", Repo: "r"}
	results, err := pipeline.Poll(context.Background(), pipeline.Deps{
		Tracker:         localmd.Tracker{Dir: filepath.Join(dir, "tasks"), Now: time.Now},
		Publisher:       github.Publisher{Client: client, Reviewers: []string{"kim"}},
		Notifier:        notify.Log{Path: filepath.Join(folder, "notify.log"), Now: time.Now},
		Agent:           agent.Command{Argv: []string{filepath.Join(dir, "agent.sh")}, Runner: host},
		Runner:          host,
		Journal:         j,
		Reported:        state.File{Path: filepath.Join(folder, "state.json")},
		RepoURL:         filepath.Join(dir, "remote.git"),
		Base:            "main",
		WorkRoot:        filepath.Join(folder, "work"),
		FactoryVersion:  "scenario",
		MaxAttempts:     3,
		MaxDuration:     time.Hour,
		MaxCIReworks:    1,
		NotifyConflicts: true,
		RevertWatch:     30 * 24 * time.Hour,
		Now:             time.Now,
		Logf:            func(format string, args ...any) { fmt.Fprintf(os.Stderr, format+"\n", args...) },
	}, 0)
	ids := make([]string, 0, len(results))
	for id := range results {
		ids = append(ids, id)
	}
	slices.Sort(ids)
	for _, id := range ids {
		r := results[id]
		fmt.Printf("%s\t%s\t%d\t%s\t%s\n", id, r.Outcome, r.Attempts, r.URL, r.Detail)
	}
	return err
}
