package main

import (
	"strings"
	"testing"
	"time"

	"software-factory/internal/agent"
)

func TestBuild_AgentRetries(t *testing.T) {
	withAgent := func(agentConf string) string {
		return "sandbox:\n  kind: host\nreviewer: {command: [sh]}\n" + strings.Replace(validRest, "agent:\n  command: [\"true\"]\n", agentConf, 1)
	}
	cases := []struct {
		conf     string
		retries  int
		delay    time.Duration
		patterns int
		wantErr  string
	}{
		{"agent: {command: [sh]}\n", 0, time.Minute, len(agent.DefaultTransientPatterns), ""},
		{"agent: {command: [sh], retries: 2, retry_delay_seconds: 5, transient_patterns: ['(?i)busy']}\n", 2, 5 * time.Second, 1, ""},
		{"agent: {command: [sh], retries: -1}\n", 0, 0, 0, "agent.retries"},
		{"agent: {command: [sh], transient_patterns: ['(']}\n", 0, 0, 0, "agent.transient_patterns"},
	}
	for _, c := range cases {
		cfg, root, err := loadConfig(writeConfig(t, withAgent(c.conf)))
		if err != nil {
			t.Fatal(err)
		}
		deps, err := build(cfg, root, nil, "")
		if c.wantErr != "" {
			if err == nil || !strings.Contains(err.Error(), c.wantErr) {
				t.Errorf("%q: 오류 = %v", c.conf, err)
			}
			continue
		}
		if err != nil {
			t.Fatal(err)
		}
		for _, a := range []agent.Command{deps.Agent.(agent.Command), deps.Reviewer.(agent.Command)} {
			if a.Retries != c.retries || a.RetryDelay != c.delay || len(a.TransientPatterns) != c.patterns || a.Logf == nil {
				t.Errorf("%q: 명령 = %+v", c.conf, a)
			}
		}
	}
}
