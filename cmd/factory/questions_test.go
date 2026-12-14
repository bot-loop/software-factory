package main

import "testing"

func TestBuild_AskQuestions(t *testing.T) {
	for _, c := range []struct {
		agent string
		want  bool
	}{
		{"agent:\n  command: [\"true\"]\n  ask_questions: true\n", true},
		{"agent:\n  command: [\"true\"]\n", false},
	} {
		body := "sandbox:\n  kind: host\nrepo:\n  url: https://example.com/repo.git\n  base: main\ntracker:\n  kind: localmd\npublisher:\n  kind: local\nnotifier:\n  kind: log\n" + c.agent
		cfg, root, err := loadConfig(writeConfig(t, body))
		if err != nil {
			t.Fatal(err)
		}
		d, err := build(cfg, root, nil, "")
		if err != nil || d.AskQuestions != c.want {
			t.Errorf("%q: AskQuestions = %v, 오류 = %v", c.agent, d.AskQuestions, err)
		}
	}
}
