package pipeline

import (
	"reflect"
	"strings"
	"testing"
)

func TestCountTestChanges_HarnessFiles(t *testing.T) {
	t.Parallel()
	cases := []struct {
		name string
		diff string
		want TestChange
	}{
		{
			name: "conftest.py가 수집한 테스트를 비움",
			diff: `diff --git a/conftest.py b/conftest.py
--- a/conftest.py
+++ b/conftest.py
@@ -1,2 +1,5 @@
 import pytest
+
+def pytest_collection_modifyitems(config, items):
+    items.clear()
`,
			want: TestChange{HarnessFiles: 1, HarnessPaths: []string{"conftest.py"}},
		},
		{
			name: "테스트 파일 첫 줄에 빌드 태그",
			diff: `diff --git a/main_test.go b/main_test.go
--- a/main_test.go
+++ b/main_test.go
@@ -1,3 +1,5 @@
+//go:build ignore
+
 package main
`,
			want: TestChange{Files: 1, SkipsAdded: 1, SkipPaths: []string{"main_test.go"}},
		},
		{
			name: "pyproject.toml에 pytest 선택 옵션",
			diff: `diff --git a/pyproject.toml b/pyproject.toml
--- a/pyproject.toml
+++ b/pyproject.toml
@@ -3,2 +3,3 @@
 [tool.pytest.ini_options]
+addopts = "-k 'not slow'"
`,
			want: TestChange{HarnessFiles: 1, HarnessPaths: []string{"pyproject.toml"}},
		},
		{
			name: "Makefile의 테스트 명령을 true로",
			diff: `diff --git a/Makefile b/Makefile
--- a/Makefile
+++ b/Makefile
@@ -1,2 +1,2 @@
 test:
-	go test ./...
+	true
`,
			want: TestChange{HarnessFiles: 1, HarnessPaths: []string{"Makefile"}},
		},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			got := CountTestChanges(tc.diff)
			if !reflect.DeepEqual(got, tc.want) {
				t.Errorf("집계 = %+v, 기대 %+v", got, tc.want)
			}
			if !got.Weakened() {
				t.Errorf("약해졌다는 신호가 없음: %+v", got)
			}
		})
	}
}

func TestCountTestChanges_HarnessEdgeCases(t *testing.T) {
	t.Parallel()
	// pytest 설정과 무관한 pyproject.toml 변경은 세지 않는다.
	if c := CountTestChanges("diff --git a/pyproject.toml b/pyproject.toml\n--- a/pyproject.toml\n+++ b/pyproject.toml\n-version = \"1.0\"\n+version = \"1.1\"\n"); c.HarnessFiles != 0 || c.Weakened() {
		t.Errorf("버전만 바꾼 pyproject.toml을 셈: %+v", c)
	}
	// .factory.yaml은 base에서만 읽으므로 작업 브랜치에서 바꿔도 이번 검증에 영향이 없다. 그래서 세지 않는다.
	if c := CountTestChanges("diff --git a/.factory.yaml b/.factory.yaml\n--- a/.factory.yaml\n+++ b/.factory.yaml\n-verify: [\"go test ./...\"]\n+verify: [\"true\"]\n"); c.HarnessFiles != 0 {
		t.Errorf(".factory.yaml을 셈: %+v", c)
	}
	// 하위 폴더의 설정 파일도 이름으로 센다. 한 파일에 여러 줄이 바뀌어도 한 번만 센다.
	c := CountTestChanges("diff --git a/py/tox.ini b/py/tox.ini\n--- a/py/tox.ini\n+++ b/py/tox.ini\n+a\n+b\n")
	if c.HarnessFiles != 1 || !reflect.DeepEqual(c.HarnessPaths, []string{"py/tox.ini"}) {
		t.Errorf("하위 폴더 tox.ini 집계 = %+v", c)
	}
	// 옛 빌드 제약 문법도 건너뛰기로 센다.
	if c := CountTestChanges("diff --git a/a_test.go b/a_test.go\n--- a/a_test.go\n+++ b/a_test.go\n+// +build ignore\n"); c.SkipsAdded != 1 {
		t.Errorf("// +build 줄을 세지 않음: %+v", c)
	}
	// 테스트 파일에 TestMain을 더하면 실행 설정 변경으로 센다.
	c = CountTestChanges("diff --git a/pkg/main_test.go b/pkg/main_test.go\n--- a/pkg/main_test.go\n+++ b/pkg/main_test.go\n+func TestMain(m *testing.M) {\n+\tos.Exit(0)\n+}\n")
	if c.HarnessFiles != 1 || !reflect.DeepEqual(c.HarnessPaths, []string{"pkg/main_test.go"}) || c.Files != 1 {
		t.Errorf("TestMain 집계 = %+v", c)
	}
}

func TestTestChangeSummary_HarnessFiles(t *testing.T) {
	t.Parallel()
	c := TestChange{Files: 1, SkipsAdded: 1, HarnessFiles: 2, HarnessPaths: []string{"conftest.py", "Makefile"}}
	want := "테스트 파일 1개 변경(삭제 0개), 건너뛰기 표시 추가 1줄, 단언 줄 +0/-0, 테스트 실행 설정 파일 2개 변경 (`conftest.py`, `Makefile`)"
	if got := c.Summary(); got != want {
		t.Errorf("Summary = %q, 기대 %q", got, want)
	}
	only := TestChange{HarnessFiles: 1, HarnessPaths: []string{"Makefile"}}.Summary()
	if !strings.HasPrefix(only, "테스트 파일 변경 없음") || !strings.HasSuffix(only, ", 테스트 실행 설정 파일 1개 변경 (`Makefile`)") {
		t.Errorf("테스트 파일 없이 설정만 바뀐 Summary = %q", only)
	}
	if got := (TestChange{Files: 1}).Summary(); strings.Contains(got, "실행 설정") {
		t.Errorf("설정 파일 변경이 없는데 문구가 붙음: %q", got)
	}
}
