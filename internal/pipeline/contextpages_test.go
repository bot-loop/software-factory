package pipeline

import (
	"context"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"software-factory/internal/core"
	"software-factory/internal/localmd"
)

// 실행마다 구현 지시에 넣은 문맥 페이지와 상한 때문에 뺀 페이지를 저널 context_pages에 한 줄씩 남긴다.
func TestRun_RecordsContextPages(t *testing.T) {
	t.Parallel()
	task := ready("T-1")
	task.Title = "가 배포, 배포 절차와 배포 확인 고치기"
	d, f := setup(t, task)
	db := costJournal(t, &d)
	dir := t.TempDir()
	for name, body := range map[string]string{
		"가 배포.md":  "가 배포는 금요일에 하지 않는다",
		"배포 절차.md": strings.Repeat("배포 절차의 긴 줄\n", 500),
		"배포 확인.md": "배포 뒤 상태 확인 주소를 연다",
		"관계 없음.md": "이 일감과 상관없다",
	} {
		if err := os.WriteFile(filepath.Join(dir, name), []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	d.Memory = localmd.Memory{Dir: dir, MaxBytes: 8000}
	d.Agent = writer(f, "ok\n")

	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	rows, err := db.Query(`SELECT page, dropped FROM context_pages WHERE run_id = (SELECT MAX(id) FROM runs) ORDER BY dropped, page`)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = rows.Close() }()
	var got []string
	for rows.Next() {
		var page string
		var dropped int
		if err := rows.Scan(&page, &dropped); err != nil {
			t.Fatal(err)
		}
		got = append(got, page+"="+string(rune('0'+dropped)))
	}
	if want := []string{"가 배포.md=0", "배포 확인.md=0", "배포 절차.md=1"}; !reflect.DeepEqual(got, want) {
		t.Errorf("context_pages = %q, 기대 %q", got, want)
	}
}

// 기억이 설정되지 않으면 줄이 없다.
func TestRun_NoContextPagesWithoutMemory(t *testing.T) {
	t.Parallel()
	d, f := setup(t, ready("T-1"))
	db := costJournal(t, &d)
	d.Memory = nil
	d.Agent = writer(f, "ok\n")
	if res, err := Run(context.Background(), d, "T-1"); err != nil || res.Outcome != core.OutcomePublished {
		t.Fatalf("결과 = %+v, 오류 = %v", res, err)
	}
	var n int
	if err := db.QueryRow(`SELECT COUNT(*) FROM context_pages`).Scan(&n); err != nil || n != 0 {
		t.Errorf("줄 %d개, 오류 = %v", n, err)
	}
}
