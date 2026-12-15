package pipeline

import (
	"os"
	"testing"
)

// TestMain은 테스트가 띄우는 git이 사용자·시스템 설정을 읽지 않고 같은 작성자로 커밋하게 한다.
// 테스트마다 t.Setenv로 정하면 t.Parallel을 쓸 수 없어 패키지 시작에 한 번 정한다.
func TestMain(m *testing.M) {
	for k, v := range map[string]string{
		"GIT_CONFIG_GLOBAL": os.DevNull, "GIT_CONFIG_SYSTEM": os.DevNull,
		"GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.com",
		"GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.com",
	} {
		if err := os.Setenv(k, v); err != nil {
			panic(err)
		}
	}
	os.Exit(m.Run())
}
