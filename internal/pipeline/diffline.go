package pipeline

import (
	"iter"
	"strings"
)

// diffKind는 unified diff 한 줄의 종류다.
type diffKind int

const (
	diffOther   diffKind = iota // hunk 머리, 문맥 줄, mode·index 줄 등
	diffFile                    // diff --git 줄. 파일 하나의 시작
	diffHeader                  // 파일 머리의 ---, +++ 줄
	diffAdded                   // 추가 줄
	diffRemoved                 // 삭제 줄
)

// diffLines는 diff의 줄마다 종류를 붙여 내준다. 비밀값 검사, DiffSize, CountTestChanges가 같은 판정을 쓴다.
// 파일 머리는 diff --git 뒤 그 파일의 첫 @@ 전에 나온 ---, +++ 줄뿐이다.
// hunk 안의 줄은 첫 글자 하나로 판정하므로 내용이 ++나 --로 시작해도 추가·삭제 줄이다.
func diffLines(diff string) iter.Seq2[diffKind, string] {
	return func(yield func(diffKind, string) bool) {
		inHunk := false
		for _, line := range strings.Split(diff, "\n") {
			kind := diffOther
			switch {
			case strings.HasPrefix(line, "diff --git "):
				kind, inHunk = diffFile, false
			case strings.HasPrefix(line, "@@"):
				inHunk = true
			case !inHunk && (strings.HasPrefix(line, "---") || strings.HasPrefix(line, "+++")):
				kind = diffHeader
			case strings.HasPrefix(line, "+"):
				kind = diffAdded
			case strings.HasPrefix(line, "-"):
				kind = diffRemoved
			}
			if !yield(kind, line) {
				return
			}
		}
	}
}
