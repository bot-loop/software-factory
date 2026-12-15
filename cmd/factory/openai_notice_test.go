package main

import (
	"bytes"
	"context"
	"strings"
	"testing"
)

// 격리 없는 방식에서 codex를 돌리는데 셸에 OpenAI 키가 있으면 doctor가 이름마다 한 줄씩 알린다. 값은 글에 넣지 않는다.
func TestHostOpenAIKeyNotice(t *testing.T) {
	const secret = "sk-openai-test-value"
	with := func(sandbox, auth string, agent, reviewer []string) config {
		var cfg config
		cfg.Sandbox.Kind = sandbox
		cfg.Agent.Auth = auth
		cfg.Agent.Command = agent
		cfg.Reviewer.Command = reviewer
		return cfg
	}
	codex, other := []string{"codex", "exec", "--json", "-"}, []string{"sh", "-c", "codex exec"}
	line := func(name string) string {
		return "알림\t환경변수 " + name + "\t값이 있습니다. codex가 ChatGPT 로그인을 두고 이 키로 과금할 수 있습니다 (ChatGPT로 돌리려면 이 변수를 지운 셸에서 돌리거나 agent.auth: subscription을 적습니다)"
	}
	for name, c := range map[string]struct {
		cfg         config
		openai, cdx string
		want        []string
	}{
		"host, 리뷰어만 codex, OPENAI":      {with("host", "", other, codex), secret, "", []string{line(openaiKeyEnv)}},
		"host, 에이전트가 codex, CODEX":      {with("host", "", codex, nil), "", secret, []string{line(codexKeyEnv)}},
		"host, 경로로 적은 codex, 둘 다":       {with("host", "", []string{"/opt/homebrew/bin/codex", "exec"}, nil), secret, secret, []string{line(openaiKeyEnv), line(codexKeyEnv)}},
		"host, 키 없음":                    {with("host", "", codex, codex), "", "", nil},
		"host, codex 명령 없음":             {with("host", "", other, []string{"claude", "-p"}), secret, secret, nil},
		"host, agent.auth subscription": {with("host", subscriptionAuth, codex, codex), secret, secret, nil},
		"docker":                        {with("docker", "", codex, codex), secret, secret, nil},
	} {
		t.Setenv(openaiKeyEnv, c.openai)
		t.Setenv(codexKeyEnv, c.cdx)
		got := hostOpenAIKeyNotices(c.cfg)
		if strings.Join(got, "\n") != strings.Join(c.want, "\n") {
			t.Errorf("%s: 알림 = %q, 기대 %q", name, got, c.want)
		}
		for _, n := range got {
			if strings.Contains(n, secret) {
				t.Errorf("%s: 알림에 환경변수의 값이 들어갔습니다: %q", name, n)
			}
		}
	}
}

// doctor 출력에 OpenAI 키 알림 줄이 붙고, 알림은 실패로 세지 않는다.
func TestDoctor_HostOpenAIKeyNotice(t *testing.T) {
	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\n"+validRest+"reviewer:\n  command: [\"codex\", \"exec\", \"--json\", \"--skip-git-repo-check\", \"-\"]\n"))
	if err != nil {
		t.Fatal(err)
	}
	d, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	run := func(key string) (string, error) {
		t.Setenv(openaiKeyEnv, key)
		t.Setenv(codexKeyEnv, "")
		var out bytes.Buffer
		err := doctor(context.Background(), &out, cfg, d, t.TempDir())
		return out.String(), err
	}
	without, errWithout := run("")
	with, errWith := run("dummy-key-0000")
	want := "알림\t환경변수 " + openaiKeyEnv + "\t"
	if !strings.Contains(with, want) {
		t.Errorf("doctor 출력에 OpenAI 키 알림이 없음:\n%s", with)
	}
	if strings.Contains(with, "dummy-key-0000") {
		t.Errorf("doctor 출력에 환경변수의 값이 들어갔습니다:\n%s", with)
	}
	if strings.Contains(without, want) {
		t.Errorf("키가 없는데 알림이 있음:\n%s", without)
	}
	if (errWith == nil) != (errWithout == nil) || (errWith != nil && errWith.Error() != errWithout.Error()) {
		t.Errorf("알림 때문에 결과가 바뀜: 키 있음 %v, 키 없음 %v", errWith, errWithout)
	}
}
