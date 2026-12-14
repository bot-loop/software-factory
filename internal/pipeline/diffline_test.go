package pipeline

import (
	"context"
	"strings"
	"testing"

	"software-factory/internal/core"
)

// plusDiff는 내용이 ++, --로 시작하는 줄을 더하고 지운 diff다. 파일 머리의 ---, +++ 줄은 이름에 비밀값을 품는다.
var plusDiff = strings.Join([]string{
	"diff --git a/" + fakeSecret + "_test.go b/" + fakeSecret + "_test.go",
	"--- a/" + fakeSecret + "_test.go",
	"+++ b/" + fakeSecret + "_test.go",
	"@@ -1,2 +1,2 @@",
	"---i; assert(x)",
	"+++" + fakeSecret + "; assert(y)",
	" 문맥",
}, "\n")

// 추가 줄 내용이 ++로 시작해도 비밀값 검사가 본다. 파일 머리 줄은 보지 않는다.
func TestLeakedSecrets_ContentStartingWithPlus(t *testing.T) {
	t.Parallel()
	secrets := map[string]string{"TOKEN": fakeSecret}
	if got := leakedSecrets(plusDiff, secrets); len(got) != 1 || got[0] != "TOKEN" {
		t.Errorf("찾은 이름 = %v", got)
	}
	head := strings.Join(strings.Split(plusDiff, "\n")[:4], "\n")
	if got := leakedSecrets(head, secrets); len(got) != 0 {
		t.Errorf("파일 머리 줄에서 찾음: %v", got)
	}
}

// 내용이 ++, --로 시작하는 줄도 줄 수와 단언 줄에 센다.
func TestDiffCounts_ContentStartingWithSigns(t *testing.T) {
	t.Parallel()
	if got, want := DiffSize(plusDiff), (Size{Files: 1, Added: 1, Removed: 1, TestAdded: 1, TestRemoved: 1}); got != want {
		t.Errorf("크기 = %+v, 기대 %+v", got, want)
	}
	if got := CountTestChanges(plusDiff); got.Files != 1 || got.AssertsAdded != 1 || got.AssertsRemoved != 1 {
		t.Errorf("테스트 변경 = %+v", got)
	}
}

// 에이전트가 ++로 시작하는 줄에 비밀값을 써도 올리지 않고 멈춘다.
func TestRun_StopsOnSecretAfterPlusPrefix(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Secrets = map[string]string{"GITHUB_TOKEN": fakeSecret}
	d.Agent = writer(f, "ok\n++"+fakeSecret+"\n")

	res, err := Run(context.Background(), d, "T-1")
	if err != nil || res.Outcome != core.OutcomeEscalated || len(f.opened) != 0 {
		t.Fatalf("결과 = %+v, 오류 = %v, 검토 요청 %d개", res, err, len(f.opened))
	}
}

// 지운 줄에 든 비밀값은 올라가지 않으므로 멈추지 않는다.
func TestLeakedSecrets_IgnoresRemovedLines(t *testing.T) {
	t.Parallel()
	diff := "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-token=" + fakeSecret + "\n+token=$TOKEN\n"
	if got := leakedSecrets(diff, map[string]string{"TOKEN": fakeSecret}); len(got) != 0 {
		t.Errorf("찾은 이름 = %v", got)
	}
}
