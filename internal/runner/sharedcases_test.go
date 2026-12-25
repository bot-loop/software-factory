package runner

import (
	"bytes"
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"testing"
)

// Rust crates/factory가 같은 파일을 읽어 Go와 같은 인자와 환경변수를 만드는지 본다(crates/factory/tests/runner.rs).
// 기대값은 UPDATE_FACTORY_CASES=1일 때 Go가 다시 쓴다. Rust로는 쓰지 않는다.
const sharedDir = "../../testdata/factory/judge"

// sharedCases는 사례마다 want로 기대값을 구해 적힌 값과 견준다. want는 사례의 기대값 칸을 채운 사본을 돌려준다.
func sharedCases[C any](t *testing.T, name string, atLeast int, want func(c C) C) {
	t.Helper()
	path := filepath.Join(sharedDir, name)
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var cases []C
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&cases); err != nil {
		t.Fatalf("%s: %v", path, err)
	}
	if len(cases) < atLeast {
		t.Fatalf("%s: 사례가 %d개뿐임. %d개 이상이어야 함", path, len(cases), atLeast)
	}
	got := make([]C, len(cases))
	for i, c := range cases {
		got[i] = want(c)
	}
	if os.Getenv("UPDATE_FACTORY_CASES") == "1" {
		var out bytes.Buffer
		enc := json.NewEncoder(&out)
		enc.SetEscapeHTML(false)
		enc.SetIndent("", "  ")
		if err := enc.Encode(got); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, out.Bytes(), 0o644); err != nil {
			t.Fatal(err)
		}
		return
	}
	for i := range cases {
		if !reflect.DeepEqual(got[i], cases[i]) {
			t.Errorf("%s: %d번째 사례\n적힌 값 %+v\nGo 결과 %+v", name, i+1, cases[i], got[i])
		}
	}
}

// phaseNamed는 사례에 적힌 단계다.
func phaseNamed(t *testing.T, name string) Phase {
	t.Helper()
	phase, ok := map[string]Phase{"setup": PhaseSetup, "agent": PhaseAgent, "verify": PhaseVerify}[name]
	if !ok {
		t.Fatalf("모르는 단계 %q", name)
	}
	return phase
}

type dockerCase struct {
	Name         string   `json:"name"`
	Image        string   `json:"image"`
	Memory       string   `json:"memory,omitempty"`
	CPUs         string   `json:"cpus,omitempty"`
	AgentNetwork bool     `json:"agent_network,omitempty"`
	AgentEnv     []string `json:"agent_env,omitempty"`
	Owner        string   `json:"owner,omitempty"`
	Container    string   `json:"container"`
	Dir          string   `json:"dir"`
	Phase        string   `json:"phase"`
	Argv         []string `json:"argv"`
	ViaNetwork   string   `json:"via_network,omitempty"`
	ViaProxy     string   `json:"via_proxy,omitempty"`
	Args         []string `json:"args"`
}

func TestDockerArgs_SharedCases(t *testing.T) {
	// 사용자 번호는 돌리는 컴퓨터마다 달라 사례에는 자리만 적는다
	user := strconv.Itoa(os.Getuid()) + ":" + strconv.Itoa(os.Getgid())
	sharedCases(t, "docker-args.json", 9, func(c dockerCase) dockerCase {
		d := Docker{Image: c.Image, Memory: c.Memory, CPUs: c.CPUs, AgentNetwork: c.AgentNetwork, AgentEnv: c.AgentEnv, Owner: c.Owner}
		var via *egress
		if c.ViaNetwork != "" {
			via = &egress{network: c.ViaNetwork, proxy: c.ViaProxy}
		}
		c.Args = d.Args(c.Container, c.Dir, phaseNamed(t, c.Phase), c.Argv, via)
		i := slices.Index(c.Args, "--user")
		if i < 0 || c.Args[i+1] != user {
			t.Fatalf("%s: --user가 이 프로세스의 번호(%s)가 아님: %q", c.Name, user, c.Args)
		}
		c.Args[i+1] = "UID:GID"
		return c
	})
}

type envCase struct {
	Name      string   `json:"name"`
	Drop      []string `json:"drop"`
	AgentKeep []string `json:"agent_keep"`
	Offline   bool     `json:"offline"`
	Phase     string   `json:"phase"`
	Environ   []string `json:"environ"`
	Env       []string `json:"env"` // 이름순
}

func TestHostEnv_SharedCases(t *testing.T) {
	before := os.Environ()
	setAll := func(environ []string) {
		os.Clearenv()
		for _, kv := range environ {
			name, value, _ := strings.Cut(kv, "=")
			if err := os.Setenv(name, value); err != nil {
				t.Fatal(err)
			}
		}
	}
	t.Cleanup(func() { setAll(before) })
	sharedCases(t, "host-env.json", 9, func(c envCase) envCase {
		setAll(c.Environ)
		c.Env = Host{Drop: c.Drop, AgentKeep: c.AgentKeep, Offline: c.Offline}.env(phaseNamed(t, c.Phase))
		slices.Sort(c.Env)
		// 사례를 쓸지 정하는 값과 임시 폴더를 되돌려 둔다
		setAll(before)
		return c
	})
}
