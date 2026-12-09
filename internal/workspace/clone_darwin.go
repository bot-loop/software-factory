package workspace

import "golang.org/x/sys/unix"

// cloneFile은 내용을 복사하지 않고 같은 블록을 가리키는 파일을 만든다 (APFS). 안 되는 파일 시스템이면 오류다.
func cloneFile(src, dst string) error {
	return unix.Clonefile(src, dst, unix.CLONE_NOFOLLOW)
}
