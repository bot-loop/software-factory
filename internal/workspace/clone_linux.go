package workspace

import (
	"errors"
	"os"

	"golang.org/x/sys/unix"
)

// cloneFile은 내용을 복사하지 않고 같은 블록을 가리키는 파일을 만든다 (btrfs, xfs). 안 되는 파일 시스템이면 오류다.
func cloneFile(src, dst string) (err error) {
	in, err := os.Open(src)
	if err != nil {
		return err
	}
	defer func() { _ = in.Close() }() // 읽기만 한 파일
	info, err := in.Stat()
	if err != nil {
		return err
	}
	out, err := os.OpenFile(dst, os.O_CREATE|os.O_WRONLY|os.O_EXCL, info.Mode().Perm())
	if err != nil {
		return err
	}
	if err := unix.IoctlFileClone(int(out.Fd()), int(in.Fd())); err != nil {
		return errors.Join(err, out.Close(), os.Remove(dst))
	}
	return out.Close()
}
