package pipeline

import (
	"context"
	"errors"
	"strings"
	"testing"

	"software-factory/internal/core"
)

// conflictFakes는 결과물 창구에 충돌 여부를 더한다. asked는 물은 횟수다.
type conflictFakes struct {
	*fakes
	conflicted bool
	head       string
	err        error
	asked      int
}

func (c *conflictFakes) Conflicted(context.Context, string) (bool, string, error) {
	c.asked++
	return c.conflicted, c.head, c.err
}

func conflicts(f *fakes) []string {
	var out []string
	for _, msg := range f.notified {
		if strings.HasPrefix(msg, "[base와 충돌]") {
			out = append(out, msg)
		}
	}
	return out
}

func conflictSetup(t *testing.T, on bool) (Deps, *conflictFakes) {
	t.Helper()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("첫 실행 = %+v, 오류 = %v", res, err)
	}
	c := &conflictFakes{fakes: f, conflicted: true, head: "sha1"}
	d.Publisher = c
	d.NotifyConflicts = on
	return d, c
}

// 검토 요청이 base와 충돌하면 head 커밋마다 한 번 알린다. 묻다가 오류가 나도 poll은 계속한다.
func TestPoll_NotifiesConflictOncePerHead(t *testing.T) {
	t.Parallel()
	d, c := conflictSetup(t, true)
	ctx := context.Background()
	for i := 0; i < 2; i++ {
		if _, err := Poll(ctx, d, 0); err != nil {
			t.Fatal(err)
		}
	}
	want := "[base와 충돌] T-1 hello 추가\n검토 요청이 base와 충돌해 병합할 수 없습니다: cr://factory/T-1"
	if got := conflicts(c.fakes); len(got) != 1 || got[0] != want {
		t.Fatalf("알림 = %q", got)
	}
	c.head = "sha2"
	if _, err := Poll(ctx, d, 0); err != nil || len(conflicts(c.fakes)) != 2 {
		t.Errorf("새 head에 알리지 않음: %q %v", conflicts(c.fakes), err)
	}
	c.err = errors.New("서버 오류")
	if _, err := Poll(ctx, d, 0); err != nil {
		t.Errorf("묻다가 난 오류로 poll이 멈춤: %v", err)
	}
}

// 키를 적지 않으면 묻지 않는다.
func TestPoll_ConflictsOffByDefault(t *testing.T) {
	t.Parallel()
	d, c := conflictSetup(t, false)
	if _, err := Poll(context.Background(), d, 0); err != nil || c.asked != 0 || len(conflicts(c.fakes)) != 0 {
		t.Errorf("물은 횟수 %d, 알림 %q, 오류 %v", c.asked, conflicts(c.fakes), err)
	}
}
