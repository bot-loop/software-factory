package pipeline

import (
	"go/build"
	"io"
	"maps"
	"slices"
	"strings"
	"testing"
)

// goPlatform이 이름을 읽는 법과 GOOS·GOARCH 표가 Go 도구와 같은지 본다.
// 어느 대상과도 맞지 않는 GOOS, GOARCH로 물으면 Go가 빼는 파일이 곧 빌드 대상이 붙은 파일이다.
func TestGoPlatform_AgreesWithGoBuild(t *testing.T) {
	t.Parallel()
	ctx := build.Default
	ctx.GOOS, ctx.GOARCH = "없음", "없음"
	ctx.OpenFile = func(string) (io.ReadCloser, error) {
		return io.NopCloser(strings.NewReader("package a\n")), nil
	}
	names := []string{
		"a_test.go", "linux_test.go", "linux_amd64_test.go", "a_linux_amd64_test.go", "a_amd64_linux_test.go",
		"a_linux_x_test.go", "a_windows.x_test.go", "a.windows_test.go", "a_unix_test.go", "a_Linux_test.go", "a_linux_test_test.go",
	}
	for _, set := range []map[string]bool{goOS, goArch} {
		for word := range maps.Keys(set) {
			names = append(names, "a_"+word+"_test.go")
		}
	}
	slices.Sort(names)
	for _, name := range names {
		match, err := ctx.MatchFile(".", name)
		if err != nil {
			t.Fatal(err)
		}
		if got := goPlatform("pkg/" + name); (got == "") != match {
			t.Errorf("goPlatform(%q) = %q, Go가 컴파일하는지 = %v", name, got, match)
		}
	}
}
