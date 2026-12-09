// Package gitx는 git 명령을 실행한다.
package gitx

import (
	"context"
	"fmt"
	"os/exec"
	"strings"
)

// Run은 dir에서 git을 실행하고 출력을 돌려준다. 실패하면 출력이 오류에 들어간다.
func Run(ctx context.Context, dir string, args ...string) (string, error) {
	cmd := exec.CommandContext(ctx, "git", args...)
	cmd.Dir = dir
	out, err := cmd.CombinedOutput()
	text := strings.TrimSpace(string(out))
	if err != nil {
		return text, fmt.Errorf("git %s: %w: %s", strings.Join(args, " "), err, text)
	}
	return text, nil
}
