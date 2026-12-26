package pipeline

import (
	"path"
	"slices"
	"strings"
)

// goSkips는 `go test ./...`가 경로 때문에 돌리지 않는 자리인지 본다. file은 _test.go 파일의 경로다.
// Go는 testdata와 vendor 폴더, `_`나 `.`으로 시작하는 폴더와 파일을 뺀다.
func goSkips(file string) bool {
	return slices.ContainsFunc(strings.Split(file, "/"), func(part string) bool {
		return part == "testdata" || part == "vendor" || strings.HasPrefix(part, "_") || strings.HasPrefix(part, ".")
	})
}

// goPlatform은 Go 테스트 파일이 이름 끝의 GOOS·GOARCH로 정한 빌드 대상이다(a_linux_arm64_test.go면 linux_arm64). 없으면 빈 값이다.
// 이름을 읽는 순서는 go/build의 goodOSArchFile과 같다: 첫 점에서 자르고, 첫 `_` 앞은 보지 않는다.
func goPlatform(file string) string {
	name, _, _ := strings.Cut(path.Base(file), ".")
	parts := strings.Split(name, "_")[1:]
	if n := len(parts); n > 0 && parts[n-1] == "test" {
		parts = parts[:n-1]
	}
	n := len(parts)
	switch {
	case n >= 2 && goOS[parts[n-2]] && goArch[parts[n-1]]:
		return parts[n-2] + "_" + parts[n-1]
	case n >= 1 && (goOS[parts[n-1]] || goArch[parts[n-1]]):
		return parts[n-1]
	}
	return ""
}

// goOS와 goArch는 Go 1.27의 internal/syslist에 있는 KnownOS와 KnownArch다. Go가 밖으로 내보내지 않아 옮겨 적었다.
var (
	goOS = words(`aix android darwin dragonfly freebsd hurd illumos ios js linux nacl netbsd openbsd plan9 solaris
		wasip1 windows zos`)
	goArch = words(`386 amd64 amd64p32 arm armbe arm64 arm64be loong64 mips mipsle mips64 mips64le mips64p32 mips64p32le
		ppc ppc64 ppc64le riscv riscv64 s390 s390x sparc sparc64 wasm`)
)

func words(s string) map[string]bool {
	set := map[string]bool{}
	for _, w := range strings.Fields(s) {
		set[w] = true
	}
	return set
}
