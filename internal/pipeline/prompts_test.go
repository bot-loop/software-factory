package pipeline

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// .github/ISSUE_TEMPLATE/agent-task.md로 쓴 이슈는 준비 조건(SpecProblem)을 통과한다.
// 채우지 않은 양식 그대로도 통과한다. 막지 않는 것은 정한 일이고, 사람이 ready를 붙이는 것이 관문이다.
func TestSpecProblem_AgentTaskTemplate(t *testing.T) {
	raw, err := os.ReadFile(filepath.Join("..", "..", ".github", "ISSUE_TEMPLATE", "agent-task.md"))
	if err != nil {
		t.Fatal(err)
	}
	front, tpl, ok := strings.Cut(strings.TrimPrefix(string(raw), "---\n"), "\n---\n")
	if !ok || !strings.Contains(front, "name: 에이전트 일감") {
		t.Fatalf("머리말 = %q", front)
	}
	if p := SpecProblem(tpl); p != "" {
		t.Errorf("채우지 않은 양식: %s", p)
	}

	const empty = "- [ ] 조건 1: 무엇을 하면 무엇이 관찰됨\n- [ ] 조건 2\n- 바뀌지 않아야 하는 동작: 기존 동작 가운데 깨지면 안 되는 것\n"
	if !strings.Contains(tpl, empty) {
		t.Fatalf("양식의 완료 조건 항목이 바뀜:\n%s", tpl)
	}
	filled := strings.Replace(tpl, empty, "- [ ] `factory poll`을 돌리면 로그에 상한이 찍힘\n", 1)
	if p := SpecProblem(filled); p != "" {
		t.Errorf("채운 양식: %s", p)
	}
	if p := SpecProblem(strings.Replace(tpl, empty, "- [ ] 상한 값은 미정\n", 1)); p == "" {
		t.Error("미정 표시가 남은 양식을 통과시킴")
	}
}
