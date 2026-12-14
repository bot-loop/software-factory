package pipeline

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"

	"software-factory/internal/workspace"
)

// diskKey는 남은 디스크 알림의 Reported 열쇠다. 사유를 부족과 충분으로 번갈아 적어 부족해질 때마다 한 번 알린다.
const diskKey = "디스크:"

// diskLow는 MinFreeBytes가 있고 남은 공간이 그보다 적은지다. 적으면 what을 시작하지 않는다고 로그에 남기고, 부족해진 뒤 처음이면 알린다.
// 알림이 실패해도 로그만 남기고 poll은 이어 간다.
func (d Deps) diskLow(ctx context.Context, what string) (bool, error) {
	if d.MinFreeBytes == 0 {
		return false, nil
	}
	free, err := d.FreeBytes()
	if err != nil {
		return false, fmt.Errorf("남은 디스크를 재지 못했습니다: %w", err)
	}
	if free >= d.MinFreeBytes {
		_, err := d.Reported.FirstTime(diskKey, "충분")
		return false, err
	}
	d.Logf("남은 디스크가 %dMB라 %s을 시작하지 않습니다 (하한 %dMB)", free>>20, what, d.MinFreeBytes>>20)
	first, err := d.Reported.FirstTime(diskKey, "부족")
	if err != nil || !first {
		return true, err
	}
	msg := fmt.Sprintf("[디스크 부족] 남은 디스크가 %dMB라 새 일감과 재작업을 시작하지 않습니다 (하한 limits.min_free_mb %dMB). factory clean으로 결말이 난 일감의 작업 폴더를 지울 수 있습니다.",
		free>>20, d.MinFreeBytes>>20)
	if err := d.Notifier.Notify(ctx, msg); err != nil {
		d.Logf("디스크 부족 알림 실패: %v", err)
	}
	return true, nil
}

// Clean은 결말이 난 일감(저널의 마지막 실행이 올라갔고 그 검토 요청이 병합되거나 닫힘)의 작업 폴더를 지우고 지운 폴더 이름을 이름 순으로 돌려준다.
// 같은 폴더 이름(workspace.Slug)을 쓰는 일감이 여럿이면 모두 결말이 났을 때만 지운다. 저널에 없는 폴더는 두고, 잠금은 부른 쪽이 쥔다.
func Clean(ctx context.Context, d Deps) ([]string, error) {
	entries, err := os.ReadDir(d.WorkRoot)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	settled, err := d.Journal.SettledTasks()
	if err != nil {
		return nil, fmt.Errorf("저널: %w", err)
	}
	done, pending := map[string]bool{}, map[string]bool{} // 폴더 이름 → 그 이름을 쓰는 일감 중 결말이 난 것, 안 난 것이 있는지
	for id, ok := range settled {
		if ok {
			done[workspace.Slug(id)] = true
		} else {
			pending[workspace.Slug(id)] = true
		}
	}
	var removed []string
	for _, e := range entries {
		if !e.IsDir() || !done[e.Name()] || pending[e.Name()] {
			continue
		}
		if err := ctx.Err(); err != nil {
			return removed, err
		}
		if err := workspace.RemoveAll(filepath.Join(d.WorkRoot, e.Name())); err != nil {
			return removed, err
		}
		removed = append(removed, e.Name())
	}
	return removed, nil
}
