package pipeline

import (
	"context"
	"strings"
	"testing"

	"software-factory/internal/core"
)

func TestDiffSize(t *testing.T) {
	t.Parallel()
	diff := strings.Join([]string{
		"diff --git a/main.go b/main.go",
		"--- a/main.go",
		"+++ b/main.go",
		"@@ -1,2 +1,3 @@",
		" package main",
		"-var x = 1",
		"+var x = 2",
		"+var y = 3",
		"diff --git a/main_test.go b/main_test.go",
		"new file mode 100644",
		"--- /dev/null",
		"+++ b/main_test.go",
		"@@ -0,0 +1,2 @@",
		"+package main",
		"+// 테스트",
		"diff --git a/logo.png b/logo.png",
		"Binary files a/logo.png and b/logo.png differ",
		"diff --git a/old_test.go b/old_test.go",
		"deleted file mode 100644",
		"--- a/old_test.go",
		"+++ /dev/null",
		"@@ -1 +0,0 @@",
		"-package main",
	}, "\n")
	want := Size{Files: 4, Added: 4, Removed: 2, TestAdded: 2, TestRemoved: 1}
	if got := DiffSize(diff); got != want {
		t.Errorf("%+v, 기대 %+v", got, want)
	}
	if got := DiffSize(""); got != (Size{}) {
		t.Errorf("빈 diff = %+v", got)
	}
}

// 검토 요청 본문의 테스트 변경 줄 바로 다음에 변경 크기 줄이 온다.
func TestRun_BodyShowsDiffSize(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	want := "\n변경 크기: 파일 1개, 추가 1줄, 삭제 0줄 (테스트 파일 추가 0줄, 삭제 0줄)"
	body := f.opened[0].Body
	if i := strings.Index(body, "테스트 변경: "); i < 0 || !strings.HasPrefix(body[i+strings.Index(body[i:], "\n"):], want) {
		t.Errorf("본문:\n%s", body)
	}
}
