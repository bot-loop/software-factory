package pipeline

import (
	"context"
	"strings"
	"testing"

	"software-factory/internal/core"
)

// pagesMemory는 정해 둔 문맥 페이지 이름을 돌려주는 기억이다.
type pagesMemory struct {
	used, dropped []string
}

func (m pagesMemory) Context(context.Context, core.Task) (string, []string, []string, error) {
	return "기억", m.used, m.dropped, nil
}

func (m pagesMemory) Record(context.Context, core.RunRecord) error { return nil }

// 검토 요청 본문에 지시에 넣은 문맥 페이지와 상한 때문에 뺀 페이지를 한 줄씩 적는다. 재작업도 같다.
func TestRun_BodyListsContextPages(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n", "ok ok\n")
	d.Memory = pagesMemory{used: []string{"줄 끝 규칙.md", "runs/app--T-1.md"}, dropped: []string{"배포 절차.md"}}
	ctx := context.Background()
	if res, err := Run(ctx, d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	want := "\n\n지시에 넣은 문맥 페이지: `줄 끝 규칙.md`, `runs/app--T-1.md`\n문맥 상한(memory.max_bytes) 때문에 넣지 못한 페이지: `배포 절차.md`"
	if body := f.opened[0].Body; !strings.HasSuffix(body, "건너뛰었습니다."+want) {
		t.Errorf("본문:\n%s", body)
	}
	f.feedback = []core.Feedback{{Author: "me", Body: "두 번"}}
	if results, err := Poll(ctx, d, 0); err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Fatalf("재작업 = %+v, 오류 = %v", results, err)
	}
	if body := f.opened[len(f.opened)-1].Body; len(f.opened) != 2 || !strings.Contains(body, want) {
		t.Errorf("재작업 본문:\n%s", body)
	}
}

// 넣은 페이지만 있으면 한 줄, 둘 다 없거나 기억이 없으면 본문은 전과 같다.
func TestRun_BodyContextPagesOnlyWhenPresent(t *testing.T) {
	t.Parallel()
	for name, c := range map[string]struct {
		memory core.Memory
		want   string
		absent []string
	}{
		"넣은 것만":  {pagesMemory{used: []string{"a.md"}}, "건너뛰었습니다.\n\n지시에 넣은 문맥 페이지: `a.md`", []string{"넣지 못한 페이지"}},
		"둘 다 없음": {pagesMemory{}, "건너뛰었습니다.", []string{"문맥 페이지", "넣지 못한 페이지"}},
		"기억 없음":  {nil, "건너뛰었습니다.", []string{"문맥 페이지", "넣지 못한 페이지"}},
	} {
		d, f := setup(t, ready("T-1"))
		d.Agent = writer(f, "ok\n")
		d.Memory = c.memory
		if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
			t.Fatalf("%s: 결과 = %+v, 오류 = %v", name, res, err)
		}
		body := f.opened[0].Body
		if !strings.HasSuffix(body, c.want) {
			t.Errorf("%s: 본문:\n%s", name, body)
		}
		for _, s := range c.absent {
			if strings.Contains(body, s) {
				t.Errorf("%s: 본문에 %q가 있음:\n%s", name, s, body)
			}
		}
	}
}
