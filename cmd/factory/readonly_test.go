package main

import (
	"strings"
	"testing"
)

// status와 stats는 저널만 읽는다. GitHub 토큰이 없는 셸에서도 돌아야 한다.
// 일감 창구를 부르는 명령(list)은 전처럼 토큰을 요구한다.
func TestReadOnlyCommandsNeedNoToken(t *testing.T) {
	t.Setenv(tokenEnv, "")
	for _, env := range ghTokenEnvs {
		t.Setenv(env, "")
	}
	body := strings.Replace("sandbox:\n  kind: host\n"+validRest, "tracker:\n  kind: localmd",
		"tracker:\n  kind: github\n  owner: me\n  repo: app\n  allowed_authors: [me]", 1)
	body = strings.Replace(body, "publisher:\n  kind: local", "publisher:\n  kind: github", 1)
	path := writeConfig(t, body)
	for _, cmd := range []string{"status", "stats"} {
		var out strings.Builder
		if err := runProject(t.Context(), path, []string{cmd}, &out, ""); err != nil {
			t.Errorf("%s: %v", cmd, err)
		}
	}
	var out strings.Builder
	if err := runProject(t.Context(), path, []string{"list"}, &out, ""); err == nil || !strings.Contains(err.Error(), tokenEnv) {
		t.Errorf("토큰 없는 list의 오류 = %v, %s를 말해야 함", err, tokenEnv)
	}
}
