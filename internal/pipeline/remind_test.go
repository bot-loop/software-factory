package pipeline

import (
	"context"
	"errors"
	"strings"
	"testing"
	"time"

	"software-factory/internal/core"
)

const day = 24 * time.Hour

// clock은 d.Now를 테스트가 움직이는 시계로 바꾸고, 그 시계를 앞으로 돌리는 함수를 돌려준다.
func clock(d *Deps) (advance func(time.Duration)) {
	now := d.Now()
	d.Now = func() time.Time { return now }
	return func(by time.Duration) { now = now.Add(by) }
}

// reminders는 알림 가운데 검토 대기 알림만 고른다.
func reminders(f *fakes) []string {
	var out []string
	for _, msg := range f.notified {
		if strings.HasPrefix(msg, "[검토 대기]") {
			out = append(out, msg)
		}
	}
	return out
}

// 올린 뒤 정한 날수를 넘겨 review인 일감을 poll이 알린다. 같은 일감은 그 날수마다 한 번만 알린다.
func TestPoll_RemindsReviewWaitingOncePerPeriod(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.ReviewReminder = 3 * day
	d.Agent = writer(f, "ok\n")
	advance := clock(&d)
	ctx := context.Background()
	poll := func(want int, when string) {
		t.Helper()
		if _, err := Poll(ctx, d, 0); err != nil {
			t.Fatal(err)
		}
		if got := reminders(f); len(got) != want {
			t.Fatalf("%s: 검토 대기 알림 %d개, 기대 %d개: %v", when, len(got), want, got)
		}
	}

	poll(0, "올린 직후")
	advance(3*day - time.Minute)
	poll(0, "날수를 넘기기 전")
	advance(time.Minute)
	poll(1, "3일째")
	if msg := reminders(f)[0]; !strings.Contains(msg, "T-1 hello 추가") || !strings.Contains(msg, "3일째") || !strings.Contains(msg, "cr://factory/T-1") {
		t.Errorf("알림 = %q", msg)
	}
	poll(1, "알린 직후의 poll")
	advance(2 * day)
	poll(1, "알린 지 2일")
	advance(day)
	poll(2, "알린 지 3일")
	if msg := reminders(f)[1]; !strings.Contains(msg, "6일째") {
		t.Errorf("두 번째 알림 = %q", msg)
	}
}

func TestPoll_NoReminderWhenDaysNotSet(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.Agent = writer(f, "ok\n")
	advance := clock(&d)
	if _, err := Poll(context.Background(), d, 0); err != nil {
		t.Fatal(err)
	}
	advance(30 * day)

	if _, err := Poll(context.Background(), d, 0); err != nil {
		t.Fatal(err)
	}
	if got := reminders(f); len(got) != 0 {
		t.Errorf("날수를 적지 않았는데 알림: %v", got)
	}
}

// 검토 요청의 결말이 난 일감과, 저널에 올린 기록이 없는 일감(사람이 직접 review로 바꾼 것)은 알리지 않는다.
func TestPoll_NoReminderForSettledOrUnpublished(t *testing.T) {
	t.Parallel()
	manual := ready("T-9")
	manual.Status = core.StatusReview
	d, f := setup(t, ready("T-1"), manual)
	d.ReviewReminder = 3 * day
	d.Agent = writer(f, "ok\n")
	advance := clock(&d)
	if _, err := Poll(context.Background(), d, 0); err != nil {
		t.Fatal(err)
	}
	f.settled = map[string]string{"factory/T-1": core.ReviewMerged}
	advance(10 * day)

	if _, err := Poll(context.Background(), d, 0); err != nil {
		t.Fatal(err)
	}
	if got := reminders(f); len(got) != 0 {
		t.Errorf("알리지 않아야 할 일감을 알림: %v", got)
	}
}

// 재작업으로 다시 올리면 기다린 시간을 그때부터 다시 센다.
func TestPoll_ReworkRestartsReminderClock(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.ReviewReminder = 3 * day
	d.Agent = writer(f, "ok\n", "ok ok\n")
	advance := clock(&d)
	ctx := context.Background()
	if _, err := Poll(ctx, d, 0); err != nil {
		t.Fatal(err)
	}
	advance(5 * day)
	f.feedback = []core.Feedback{{Author: "me", Body: "두 번 적어 주세요"}}

	results, err := Poll(ctx, d, 0)
	if err != nil || results["T-1"].Outcome != core.OutcomePublished {
		t.Fatalf("재작업 = %+v, 오류 = %v", results, err)
	}
	if got := reminders(f); len(got) != 0 {
		t.Fatalf("방금 다시 올린 일감을 알림: %v", got)
	}
	advance(3 * day)
	if _, err := Poll(ctx, d, 0); err != nil {
		t.Fatal(err)
	}
	if got := reminders(f); len(got) != 1 || !strings.Contains(got[0], "3일째") {
		t.Errorf("다시 올린 지 3일 뒤의 알림 = %v", got)
	}
}

// failing은 켜 두면 알림이 실패하는 알림 창구다.
type failing struct {
	*fakes
	down bool
}

func (n *failing) Notify(ctx context.Context, msg string) error {
	if n.down {
		return errors.New("웹훅이 응답하지 않음")
	}
	return n.fakes.Notify(ctx, msg)
}

// 알림이 가지 않았으면 알렸다고 적지 않는다. 다음 poll이 다시 알린다.
func TestPoll_FailedReminderIsSentOnNextPoll(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	d.ReviewReminder = 3 * day
	d.Agent = writer(f, "ok\n")
	notifier := &failing{fakes: f}
	d.Notifier = notifier
	advance := clock(&d)
	ctx := context.Background()
	if _, err := Poll(ctx, d, 0); err != nil {
		t.Fatal(err)
	}
	advance(3 * day)
	notifier.down = true
	if _, err := Poll(ctx, d, 0); err != nil {
		t.Fatal(err)
	}
	notifier.down = false

	if _, err := Poll(ctx, d, 0); err != nil {
		t.Fatal(err)
	}
	if got := reminders(f); len(got) != 1 {
		t.Errorf("알림이 실패한 뒤의 poll에서 알림 %d개: %v", len(got), got)
	}
}
