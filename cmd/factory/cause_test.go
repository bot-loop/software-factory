package main

import (
	"strings"
	"testing"
	"time"

	"software-factory/internal/journal"
)

func TestPrintStats_Causes(t *testing.T) {
	var out strings.Builder
	printStats(&out, journal.Stats{
		Outcomes: []journal.OutcomeStat{{Outcome: "escalated", Runs: 3, AvgAttempts: 2}},
		Causes:   []journal.CauseStat{{Cause: "verify_exhausted", Runs: 2}, {Cause: "protected_path", Runs: 1}},
	}, false)
	if !strings.Contains(out.String(), "escalated\t3\t2.0\t0s\n원인\t실행\nverify_exhausted\t2\nprotected_path\t1\n") {
		t.Errorf("출력:\n%s", out.String())
	}

	out.Reset()
	printStats(&out, journal.Stats{Outcomes: []journal.OutcomeStat{{Outcome: "published", Runs: 1}}}, false)
	if strings.Contains(out.String(), "원인") {
		t.Errorf("원인이 없는데 원인 표가 나옴:\n%s", out.String())
	}
}

func TestDigestMessage_Causes(t *testing.T) {
	now := time.Date(2026, 12, 9, 9, 0, 0, 0, time.UTC)
	news := journal.Digest{Handed: []journal.Entry{
		{TaskID: "T-1", Title: "가", Outcome: "escalated", Cause: "protected_path"},
		{TaskID: "T-2", Title: "나", Outcome: "escalated", Cause: "verify_exhausted"},
		{TaskID: "T-3", Title: "다", Outcome: "failed", Cause: "verify_exhausted"},
		{TaskID: "T-4", Title: "라", Outcome: "escalated"},
	}}
	msg, ok := digestMessage(now.AddDate(0, 0, -7), now, []projectDigest{{name: "app", digest: news}})
	for _, want := range []string{
		"app: 올라감 0, 사람에게 넘어감 4 (verify_exhausted 2, protected_path 1)",
		"- T-1 가 (escalated, protected_path)",
		"- T-4 라 (escalated)",
	} {
		if !ok || !strings.Contains(msg, want) {
			t.Errorf("%q 없음:\n%s", want, msg)
		}
	}
}
