package agent

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"unicode/utf8"

	"software-factory/internal/runner"
)

// 에이전트 명령은 지시 글을 UTF-8로만 받는다(codex exec는 아니면 읽기를 거부한다).
// 검증 출력처럼 바깥에서 온 글에 깨진 바이트가 있어도 올바른 UTF-8로 넘겨야 한다.
func TestRun_PromptReachesAgentAsValidUTF8(t *testing.T) {
	dir := t.TempDir()
	prompt := "검증 출력: " + string([]byte{0xea, 0xb0}) + " 끝 \xff"
	c := Command{Argv: []string{"sh", "-c", "cat > got.txt"}, Runner: runner.Host{}}
	if _, err := c.Run(context.Background(), dir, prompt); err != nil {
		t.Fatal(err)
	}
	got, err := os.ReadFile(filepath.Join(dir, "got.txt"))
	if err != nil {
		t.Fatal(err)
	}
	if !utf8.Valid(got) {
		t.Fatalf("에이전트가 받은 지시가 UTF-8이 아닙니다: %q", got)
	}
	if !strings.HasPrefix(string(got), "검증 출력: ") || !strings.HasSuffix(string(got), " 끝 �") {
		t.Errorf("깨진 바이트 말고는 그대로여야 합니다: %q", got)
	}
}

// 실패한 명령의 출력 끝을 오류에 실을 때도 글자 중간에서 자르지 않는다.
func TestRun_ErrorTailKeepsRuneBoundary(t *testing.T) {
	script := "printf '가%.0s' $(seq 1 1000); exit 1" // 3000바이트. errTail(2000)이 3으로 나뉘지 않는다
	_, err := Command{Argv: []string{"sh", "-c", script}, Runner: runner.Host{}}.Run(context.Background(), t.TempDir(), "")
	if err == nil {
		t.Fatal("실패한 명령이 오류 없이 끝났습니다")
	}
	if !utf8.ValidString(err.Error()) {
		t.Errorf("오류 글이 UTF-8이 아닙니다: %q", err.Error()[:40])
	}
}
