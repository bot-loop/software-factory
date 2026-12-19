package workspace

import (
	"context"
	"errors"
	"slices"
	"strings"
	"testing"

	"software-factory/internal/runner"
)

// threat_model 파일은 base에서 읽어 작업 공간에 들고, 그 경로는 보호 경로가 된다.
func TestPrepare_ThreatModelFromBase(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	remote := remoteRepo(t, map[string]string{
		ConfigPath: "verify:\n  - true\nthreat_model: 위협.md\n",
		"위협.md":    "# 위협\n받아들인 위험: 로컬 사용자\n",
	})
	w, err := Prepare(ctx, runner.Host{}, remote, "main", t.TempDir(), "t", false)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(w.ThreatModel, "받아들인 위험: 로컬 사용자") {
		t.Errorf("ThreatModel = %q", w.ThreatModel)
	}
	if !slices.Contains(w.Protected, "위협.md") {
		t.Errorf("위협 모델 경로가 보호 경로에 없음: %q", w.Protected)
	}
}

// 적은 파일이 base에 없거나, 너무 크거나, 저장소 밖 경로면 설정 오류로 멈춘다. 적지 않으면 빈 값이다.
func TestPrepare_ThreatModelRefuses(t *testing.T) {
	isolateGit(t)
	ctx := context.Background()
	for name, files := range map[string]map[string]string{
		"파일 없음":   {ConfigPath: "verify:\n  - true\nthreat_model: none.md\n"},
		"너무 큼":    {ConfigPath: "verify:\n  - true\nthreat_model: big.md\n", "big.md": strings.Repeat("a", ThreatModelMax+1)},
		"저장소 밖":   {ConfigPath: "verify:\n  - true\nthreat_model: ../x.md\n"},
		"절대 경로":   {ConfigPath: "verify:\n  - true\nthreat_model: /etc/passwd\n"},
		"커밋 지정 꼴": {ConfigPath: "verify:\n  - true\nthreat_model: \"HEAD:x.md\"\n"},
		// 아래는 git이 읽는 파일과 보호 규칙이 맞추는 파일이 달라져 위협 모델을 고쳐도 멈추지 않을 수 있는 꼴이다
		"상위 단계":   {ConfigPath: "verify:\n  - true\nthreat_model: a/../t.md\n", "t.md": "x\n"},
		"현재 단계":   {ConfigPath: "verify:\n  - true\nthreat_model: ./t.md\n", "t.md": "x\n"},
		"glob 글자": {ConfigPath: "verify:\n  - true\nthreat_model: \"[t].md\"\n", "[t].md": "x\n"},
		"별표":      {ConfigPath: "verify:\n  - true\nthreat_model: \"t*.md\"\n", "t*.md": "x\n"},
		"끝의 /":    {ConfigPath: "verify:\n  - true\nthreat_model: t.md/\n", "t.md": "x\n"},
	} {
		if _, err := Prepare(ctx, runner.Host{}, remoteRepo(t, files), "main", t.TempDir(), "t", false); !errors.Is(err, ErrConfig) {
			t.Errorf("%s: 오류 = %v, 설정 오류여야 함", name, err)
		}
	}
	w, err := Prepare(ctx, runner.Host{}, remoteRepo(t, map[string]string{ConfigPath: "verify:\n  - true\n"}), "main", t.TempDir(), "t", false)
	if err != nil || w.ThreatModel != "" {
		t.Errorf("적지 않은 레포: ThreatModel = %q, 오류 = %v", w.ThreatModel, err)
	}
}
