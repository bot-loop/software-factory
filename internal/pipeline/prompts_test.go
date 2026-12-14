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
	t.Parallel()
	raw, err := os.ReadFile(filepath.Join("..", "..", ".github", "ISSUE_TEMPLATE", "agent-task.md"))
	if err != nil {
		t.Fatal(err)
	}
	front, tpl, ok := strings.Cut(strings.TrimPrefix(string(raw), "---\n"), "\n---\n")
	if !ok || !strings.Contains(front, "name: 에이전트 일감") {
		t.Fatalf("머리말 = %q", front)
	}
	if p := SpecProblem(tpl, nil); p != "" {
		t.Errorf("채우지 않은 양식: %s", p)
	}

	const empty = "- [ ] 조건 1: 무엇을 하면 무엇이 관찰됨\n- [ ] 조건 2\n- 바뀌지 않아야 하는 동작: 기존 동작 가운데 깨지면 안 되는 것\n"
	if !strings.Contains(tpl, empty) {
		t.Fatalf("양식의 완료 조건 항목이 바뀜:\n%s", tpl)
	}
	filled := strings.Replace(tpl, empty, "- [ ] `factory poll`을 돌리면 로그에 상한이 찍힘\n", 1)
	if p := SpecProblem(filled, nil); p != "" {
		t.Errorf("채운 양식: %s", p)
	}
	if p := SpecProblem(strings.Replace(tpl, empty, "- [ ] 상한 값은 미정\n", 1), nil); p == "" {
		t.Error("미정 표시가 남은 양식을 통과시킴")
	}
}

// 대상 레포가 required_sections로 정한 절은 제목에 그 낱말이 든 줄이 있어야 한다. 완료 조건과 같은 부분 일치이고 대소문자를 가리지 않는다.
func TestSpecProblem_RequiredSections(t *testing.T) {
	t.Parallel()
	const criteria = "## 완료 조건\n\n- [ ] 로그에 상한이 찍힘\n"
	cases := []struct {
		name, body string
		required   []string
		want       string
	}{
		{"빠짐", "## 목적\n\n" + criteria, []string{"검증", "범위"}, "설명에 `## 검증` 절이 없습니다."},
		{"여럿 빠지면 첫 번째", criteria, []string{"범위", "검증"}, "설명에 `## 범위` 절이 없습니다."},
		{"있음", criteria + "\n### 검증 방법\n\n## 범위\n", []string{"검증", "범위"}, ""},
		{"항목 수는 보지 않음", criteria + "\n## 검증\n", []string{"검증"}, ""},
		{"대소문자", "## Acceptance Criteria\n\n- ok\n\n## Verification steps\n", []string{"verification"}, ""},
		{"설정 없음", criteria, nil, ""},
		{"완료 조건 사유가 먼저", "## 검증\n", []string{"범위"}, "설명에 `## 완료 조건` 절이 없습니다."},
	}
	for _, c := range cases {
		if got := SpecProblem(c.body, c.required); got != c.want {
			t.Errorf("%s: %q, 기대 %q", c.name, got, c.want)
		}
	}
}
