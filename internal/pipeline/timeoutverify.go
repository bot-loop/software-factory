package pipeline

import (
	"cmp"
	"context"
	"errors"
	"slices"
	"strings"
	"time"

	"software-factory/internal/core"
	"software-factory/internal/journal"
	"software-factory/internal/workspace"
)

// defaultTimeoutVerify는 시간 초과 뒤 검증의 상한이다.
const defaultTimeoutVerify = 10 * time.Minute

// verifyTimedOut은 시간 상한을 넘긴 실행의 작업 폴더를 한 번 검증해 저널에 적고, 사람에게 보일 한 줄을 돌려준다.
// 결과와 상관없이 올리지 않는다. 상한은 이미 끝난 실행의 것이 아니라 ctx에서 새로 만든다.
// ctx가 끊기면(사람이 멈춤) 적지 않고 빈 글을 돌려준다.
func (d Deps) verifyTimedOut(ctx context.Context, task core.Task, run int64, w work) string {
	vctx, cancel := context.WithTimeout(ctx, cmp.Or(d.TimeoutVerify, defaultTimeoutVerify))
	defer cancel()
	started := d.Now()
	ok, detail := d.checkTimedOut(vctx, task, w)
	if ctx.Err() != nil {
		return ""
	}
	d.step(run, w.attempts, journal.StepTimeoutVerify, started, ok, detail)
	if ok {
		return "시간 초과 뒤 검증: 통과"
	}
	return "시간 초과 뒤 검증: 실패 (" + d.redact(detail) + ")"
}

// checkTimedOut은 올리기 전과 같은 검사(보호 경로, 범위, 비밀값)를 지난 변경만 검증 단계로 돌린다.
// 준비 명령은 네트워크가 열리므로 다시 돌리지 않는다.
func (d Deps) checkTimedOut(ctx context.Context, task core.Task, w work) (ok bool, detail string) {
	ws := w.ws
	if ws == nil {
		return false, "준비 전이라 돌리지 않음"
	}
	_, files, changed, err := ws.Collect(ctx)
	if err != nil {
		return false, "변경을 모으지 못함: " + err.Error()
	}
	if !changed {
		return false, "변경 없음"
	}
	if hit := ws.ProtectedChanges(files); len(hit) > 0 {
		return false, "보호 경로를 바꿈: " + strings.Join(hit, ", ")
	}
	if allowed := AllowedPaths(task.Body); len(allowed) > 0 {
		outside := slices.DeleteFunc(workspace.OutsidePaths(allowed, files), func(f string) bool { return slices.Contains(w.refreshed, f) })
		if len(outside) > 0 {
			return false, "일감이 정한 범위 밖을 바꿈: " + strings.Join(outside, ", ")
		}
	}
	text, err := ws.StagedText(ctx)
	if err != nil {
		return false, "변경을 모으지 못함: " + err.Error()
	}
	if names := leakedSecrets(text, d.Secrets); len(names) > 0 {
		return false, "비밀값이 들어 있음: " + strings.Join(names, ", ")
	}
	stale, err := ws.SetupStale(ctx, files)
	if err != nil {
		return false, "의존성 선언을 읽지 못함: " + err.Error()
	}
	passed, failed, _, err := ws.RunVerify(ctx)
	switch {
	case passed && err == nil:
		ok = true
	case errors.Is(ctx.Err(), context.DeadlineExceeded):
		detail = "검증도 시간을 넘김"
	case err != nil:
		detail = "검증을 돌리지 못함: " + err.Error()
	default:
		detail = failed
	}
	if stale {
		detail = strings.TrimSuffix("의존성 다시 받지 않음: "+detail, ": ")
	}
	return ok, detail
}
