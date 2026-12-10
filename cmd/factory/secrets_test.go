package main

import (
	"reflect"
	"strings"
	"testing"
)

func TestBuild_Secrets(t *testing.T) {
	t.Setenv(tokenEnv, "ghp-fake-0123456789")
	t.Setenv(jiraTokenEnv, "")
	t.Setenv(apiKeyEnv, "short") // 8바이트보다 짧으면 뺀다
	t.Setenv(oauthTokenEnv, "")
	t.Setenv("OTHER_KEY", "other-fake-value")
	t.Setenv("HOOK_URL", "https://hooks.example.com/fake")
	conf := "sandbox:\n  kind: docker\n  image: img\n  agent_env: [OTHER_KEY]\n" +
		strings.Replace(validRest, "notifier:\n  kind: log\n", "notifier: {kind: webhook, url_env: HOOK_URL, format: slack}\n", 1)
	cfg, root, err := loadConfig(writeConfig(t, conf))
	if err != nil {
		t.Fatal(err)
	}
	deps, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	want := map[string]string{tokenEnv: "ghp-fake-0123456789", "OTHER_KEY": "other-fake-value", "HOOK_URL": "https://hooks.example.com/fake"}
	if !reflect.DeepEqual(deps.Secrets, want) {
		t.Errorf("비밀값 = %v", deps.Secrets)
	}
}
