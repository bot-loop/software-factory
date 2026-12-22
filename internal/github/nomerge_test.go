package github

import (
	"context"
	"go/ast"
	"go/parser"
	"go/token"
	"io/fs"
	"net/http"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
)

func TestClient_RefusesMergeEndpoints(t *testing.T) {
	f := &fakeAPI{t: t}
	c := f.client()
	for _, r := range []struct{ method, path string }{
		{http.MethodPut, "/pulls/7/merge"}, {http.MethodPost, "/merges"}, {http.MethodPost, "/pulls/7/merge/"},
		{http.MethodPatch, "/pulls/7/merge?x=1"}, {http.MethodDelete, "/pulls/7/merge"},
	} {
		if err := c.do(context.Background(), r.method, r.path, nil, nil); err == nil || !strings.Contains(err.Error(), "병합은 사람만") {
			t.Errorf("%s %s: 오류 = %v", r.method, r.path, err)
		}
	}
	if len(f.calls) != 0 {
		t.Errorf("요청을 보냈음: %v", f.calls)
	}
	// 병합됐는지 읽는 것과 병합이 아닌 쓰기는 보낸다
	for _, r := range []struct{ method, path string }{
		{http.MethodGet, "/pulls/7/merge"}, {http.MethodPost, "/pulls"}, {http.MethodPost, "/issues/1/comments"},
	} {
		if err := c.do(context.Background(), r.method, r.path, nil, nil); err != nil {
			t.Errorf("%s %s: %v", r.method, r.path, err)
		}
	}
	if len(f.calls) != 3 {
		t.Errorf("요청 = %v", f.calls)
	}
}

// 병합을 부르는 글자는 Client.do가 막는 정규식 상수에만 있다.
func TestSource_HasNoMergeCall(t *testing.T) {
	files, allowed := 0, 0
	for _, root := range []string{"../../cmd", "../../internal"} {
		err := filepath.WalkDir(root, func(path string, d fs.DirEntry, err error) error {
			if err != nil || d.IsDir() || !strings.HasSuffix(path, ".go") || strings.HasSuffix(path, "_test.go") {
				return err
			}
			file, err := parser.ParseFile(token.NewFileSet(), path, nil, 0)
			if err != nil {
				return err
			}
			files++
			ast.Inspect(file, func(n ast.Node) bool {
				if spec, ok := n.(*ast.ValueSpec); ok && len(spec.Names) == 1 && spec.Names[0].Name == "mergeEndpointPattern" {
					allowed++
					return false
				}
				lit, ok := n.(*ast.BasicLit)
				if !ok || lit.Kind != token.STRING {
					return true
				}
				s, err := strconv.Unquote(lit.Value)
				if err != nil {
					t.Error(err)
				}
				if strings.HasSuffix(s, "/merge") || strings.Contains(s, "/merges") || strings.Contains(s, "mergePullRequest") ||
					strings.Contains(s, "enablePullRequestAutoMerge") || strings.Contains(s, "gh pr merge") {
					t.Errorf("%s: 병합을 부르는 글자 %q", path, s)
				}
				return true
			})
			return nil
		})
		if err != nil {
			t.Fatal(err)
		}
	}
	if files < 20 || allowed != 1 {
		t.Errorf("Go 파일 %d개, 허용한 상수 %d개를 봤음", files, allowed)
	}
}
