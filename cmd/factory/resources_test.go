package main

import (
	"slices"
	"testing"

	"software-factory/internal/runner"
)

// Docker 방식에서 memory·cpus를 적지 않으면 기본 상한(4g, 2)을 걸고, "0"을 적으면 끈다. 적은 값은 그대로 쓴다.
func TestBuild_DockerDefaultResources(t *testing.T) {
	for name, c := range map[string]struct {
		sandbox     string
		memory, cpu string
	}{
		"적지 않음":  {"", "4g", "2"},
		"0이면 끔":  {"  memory: \"0\"\n  cpus: \"0\"\n", "", ""},
		"적은 값":   {"  memory: 8g\n  cpus: \"1.5\"\n", "8g", "1.5"},
		"하나만 적음": {"  memory: 2g\n", "2g", "2"},
	} {
		cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: docker\n  image: img\n"+c.sandbox+validRest))
		if err != nil {
			t.Fatal(err)
		}
		deps, err := build(cfg, root, nil, "")
		if err != nil {
			t.Fatal(err)
		}
		box, ok := deps.Runner.(runner.Docker)
		if !ok {
			t.Fatalf("%s: runner = %T", name, deps.Runner)
		}
		if box.Memory != c.memory || box.CPUs != c.cpu {
			t.Errorf("%s: memory %q, cpus %q, 기대 %q, %q", name, box.Memory, box.CPUs, c.memory, c.cpu)
		}
		args := box.Args("n", t.TempDir(), runner.PhaseAgent, []string{"true"}, nil)
		if hasMem := slices.Contains(args, "--memory"); hasMem != (c.memory != "") {
			t.Errorf("%s: docker 인자에 --memory 있음 = %v: %v", name, hasMem, args)
		}
	}
}
