// Package gitx는 git 명령을 실행한다.
package gitx

import (
	"context"
	"fmt"
	"os"
	"os/exec"
	"strings"
)

// Run은 dir에서 git을 실행하고 출력을 돌려준다. 실패하면 인자와 출력이 오류에 들어간다.
// 실패한 출력과 오류에서는 주소에 든 사용자 이름과 비밀번호를 지운다.
func Run(ctx context.Context, dir string, args ...string) (string, error) {
	return RunIndex(ctx, dir, "", args...)
}

// RunIndex는 Run과 같되, index가 비어 있지 않으면 저장소의 인덱스 대신 그 파일을 인덱스로 쓴다.
// 스테이징된 내용을 건드리지 않고 다른 커밋의 파일을 꺼낼 때 쓴다.
func RunIndex(ctx context.Context, dir, index string, args ...string) (string, error) {
	cmd := exec.CommandContext(ctx, "git", args...)
	cmd.Dir = dir
	if index != "" {
		cmd.Env = append(os.Environ(), "GIT_INDEX_FILE="+index)
	}
	out, err := cmd.CombinedOutput()
	text := strings.TrimSpace(string(out))
	if err != nil {
		shown := make([]string, len(args))
		for i, a := range args {
			shown[i] = StripUserinfo(a)
		}
		text = StripUserinfo(text)
		return text, fmt.Errorf("git %s: %w: %s", strings.Join(shown, " "), err, text)
	}
	return text, nil
}
