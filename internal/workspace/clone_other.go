//go:build !darwin && !linux

package workspace

import "errors"

func cloneFile(_, _ string) error {
	return errors.New("이 운영체제에서는 파일 복제를 쓰지 않습니다")
}
