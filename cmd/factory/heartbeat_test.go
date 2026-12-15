package main

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"software-factory/internal/runner"
)

// hbEnv는 테스트가 ping 주소를 넣는 환경변수 이름이다.
const hbEnv = "FACTORY_TEST_HEARTBEAT"

// hbReceiver는 받은 요청의 경로를 모으는 수신기다. status는 답할 HTTP 상태다.
func hbReceiver(t *testing.T, status int) (*httptest.Server, func() []string) {
	t.Helper()
	var mu sync.Mutex
	var paths []string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		paths = append(paths, r.Method+" "+r.URL.RequestURI())
		mu.Unlock()
		w.WriteHeader(status)
	}))
	t.Cleanup(srv.Close)
	return srv, func() []string {
		mu.Lock()
		defer mu.Unlock()
		return slices.Clone(paths)
	}
}

// hbProject는 일감 없는 localmd 프로젝트의 설정 파일을 만든다. tasksIsFile이면 일감 폴더 자리에 파일을 두어 poll이 실패하게 한다.
func hbProject(t *testing.T, tasksIsFile bool) string {
	t.Helper()
	path := writeConfig(t, "sandbox:\n  kind: host\nheartbeat: {url_env: "+hbEnv+"}\n"+validRest)
	tasks := filepath.Join(filepath.Dir(path), "tasks")
	var err error
	if tasksIsFile {
		err = os.WriteFile(tasks, []byte("x"), 0o644)
	} else {
		err = os.Mkdir(tasks, 0o755)
	}
	if err != nil {
		t.Fatal(err)
	}
	return path
}

func TestRunProject_Heartbeat(t *testing.T) {
	t.Run("성공이면 주소 그대로", func(t *testing.T) {
		srv, got := hbReceiver(t, http.StatusOK)
		t.Setenv(hbEnv, srv.URL+"/ping/abc")
		if err := runProject(t.Context(), hbProject(t, false), []string{"poll"}, io.Discard, ""); err != nil {
			t.Fatalf("poll 오류: %v", err)
		}
		if want := []string{"GET /ping/abc"}; !slices.Equal(got(), want) {
			t.Errorf("받은 요청 = %v, 기대 %v", got(), want)
		}
	})
	t.Run("실패면 /fail", func(t *testing.T) {
		srv, got := hbReceiver(t, http.StatusOK)
		t.Setenv(hbEnv, srv.URL+"/ping/abc/")
		if err := runProject(t.Context(), hbProject(t, true), []string{"poll"}, io.Discard, ""); err == nil {
			t.Fatal("일감 폴더가 파일인데 poll이 오류 없이 끝났습니다")
		}
		if want := []string{"GET /ping/abc/fail"}; !slices.Equal(got(), want) {
			t.Errorf("받은 요청 = %v, 기대 %v", got(), want)
		}
	})
	t.Run("쿼리가 있는 주소는 경로 끝에 /fail", func(t *testing.T) {
		srv, got := hbReceiver(t, http.StatusOK)
		t.Setenv(hbEnv, srv.URL+"/ping/abc?rid=1")
		if err := runProject(t.Context(), hbProject(t, true), []string{"poll"}, io.Discard, ""); err == nil {
			t.Fatal("일감 폴더가 파일인데 poll이 오류 없이 끝났습니다")
		}
		if want := []string{"GET /ping/abc/fail?rid=1"}; !slices.Equal(got(), want) {
			t.Errorf("받은 요청 = %v, 기대 %v", got(), want)
		}
	})
	t.Run("보내지 못해도 poll 결과는 그대로", func(t *testing.T) {
		srv, _ := hbReceiver(t, http.StatusOK)
		srv.Close()
		t.Setenv(hbEnv, srv.URL+"/ping/abc")
		if err := runProject(t.Context(), hbProject(t, false), []string{"poll"}, io.Discard, ""); err != nil {
			t.Errorf("신호를 보내지 못해 poll이 실패했습니다: %v", err)
		}
	})
	t.Run("잠금 다툼이면 보내지 않음", func(t *testing.T) {
		srv, got := hbReceiver(t, http.StatusOK)
		t.Setenv(hbEnv, srv.URL+"/ping/abc")
		path := hbProject(t, false)
		dir := filepath.Join(filepath.Dir(path), ".factory")
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
		held, err := lock(dir)
		if err != nil {
			t.Fatal(err)
		}
		defer func() { _ = held.Close() }()
		if err := runProject(t.Context(), path, []string{"poll"}, io.Discard, ""); err == nil {
			t.Fatal("잠금을 쥔 동안 poll이 오류 없이 끝났습니다")
		}
		if len(got()) != 0 {
			t.Errorf("잠금 다툼인데 신호가 갔습니다: %v", got())
		}
	})
	t.Run("다른 명령은 보내지 않음", func(t *testing.T) {
		srv, got := hbReceiver(t, http.StatusOK)
		t.Setenv(hbEnv, srv.URL+"/ping/abc")
		path := hbProject(t, false)
		for _, cmd := range []string{"list", "stats", "scout"} {
			_ = runProject(t.Context(), path, []string{cmd}, io.Discard, "")
		}
		if len(got()) != 0 {
			t.Errorf("poll이 아닌 명령이 신호를 보냈습니다: %v", got())
		}
	})
}

// 오류 글에는 주소(비밀값)가 들어가지 않는다.
func TestSendHeartbeat_ErrorHidesURL(t *testing.T) {
	bad, _ := hbReceiver(t, http.StatusInternalServerError)
	redirect, _ := hbReceiver(t, http.StatusMultipleChoices)
	closed, _ := hbReceiver(t, http.StatusOK)
	closed.Close()
	for name, url := range map[string]string{"300": redirect.URL + "/ping/secret-uuid", "500": bad.URL + "/ping/secret-uuid", "연결 거부": closed.URL + "/ping/secret-uuid"} {
		err := sendHeartbeat(t.Context(), url, false)
		if err == nil {
			t.Errorf("%s: 오류가 없습니다", name)
			continue
		}
		if strings.Contains(err.Error(), "secret-uuid") || strings.Contains(err.Error(), "127.0.0.1") {
			t.Errorf("%s: 오류 글에 주소가 들어갔습니다: %v", name, err)
		}
	}
}

// ping 주소는 비밀값이다. 기록 가림에 쓰이고 host 방식의 자식 프로세스에는 넘어가지 않는다. 적었는데 비어 있으면 설정 오류다.
func TestBuild_HeartbeatSecret(t *testing.T) {
	t.Setenv(hbEnv, "https://hc-ping.example.com/fake-uuid")
	cfg, root, err := loadConfig(writeConfig(t, "sandbox:\n  kind: host\nheartbeat: {url_env: "+hbEnv+"}\n"+validRest))
	if err != nil {
		t.Fatal(err)
	}
	deps, err := build(cfg, root, nil, "")
	if err != nil {
		t.Fatal(err)
	}
	if deps.Secrets[hbEnv] != "https://hc-ping.example.com/fake-uuid" {
		t.Errorf("비밀값에 ping 주소가 없습니다: %v", deps.Secrets)
	}
	for _, phase := range []runner.Phase{runner.PhaseSetup, runner.PhaseAgent, runner.PhaseVerify} {
		if out, exit, err := deps.Runner.Run(t.Context(), t.TempDir(), phase, []string{"sh", "-c", `test -z "$` + hbEnv + `"`}, ""); err != nil || exit != 0 {
			t.Errorf("단계 %v에 ping 주소가 넘어감: exit=%d err=%v out=%q", phase, exit, err, out)
		}
	}
	t.Setenv(hbEnv, "")
	if _, err := build(cfg, root, nil, ""); err == nil || !strings.Contains(err.Error(), "heartbeat.url_env") {
		t.Errorf("환경변수가 비었을 때 오류 = %v", err)
	}
}

// -C로 여러 프로젝트를 돌리면 주소마다 신호를 끝에 한 번 보낸다. 같은 주소를 쓰는 프로젝트 중 하나라도 실패면 실패다.
func TestRun_HeartbeatOncePerURL(t *testing.T) {
	project := func(t *testing.T, root, name, env string, tasksIsFile bool) {
		t.Helper()
		dir := filepath.Join(root, name)
		if err := os.MkdirAll(dir, 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, "factory.yaml"), []byte("sandbox:\n  kind: host\nheartbeat: {url_env: "+env+"}\n"+validRest), 0o644); err != nil {
			t.Fatal(err)
		}
		tasks := filepath.Join(dir, "tasks")
		var err error
		if tasksIsFile {
			err = os.WriteFile(tasks, []byte("x"), 0o644)
		} else {
			err = os.Mkdir(tasks, 0o755)
		}
		if err != nil {
			t.Fatal(err)
		}
	}
	for _, jobs := range []string{"1", "2"} {
		t.Run("같은 주소 -j "+jobs, func(t *testing.T) {
			srv, got := hbReceiver(t, http.StatusOK)
			t.Setenv(hbEnv, srv.URL+"/ping/abc")
			root := t.TempDir()
			project(t, root, "a", hbEnv, true)
			project(t, root, "b", hbEnv, false)
			if err := run(t.Context(), []string{"-C", root, "-j", jobs, "poll"}); err == nil {
				t.Fatal("a가 실패했는데 오류가 없습니다")
			}
			if want := []string{"GET /ping/abc/fail"}; !slices.Equal(got(), want) {
				t.Errorf("받은 요청 = %v, 기대 %v", got(), want)
			}
		})
	}
	t.Run("다른 주소는 따로", func(t *testing.T) {
		srv, got := hbReceiver(t, http.StatusOK)
		t.Setenv(hbEnv, srv.URL+"/ping/a")
		t.Setenv(hbEnv+"_B", srv.URL+"/ping/b")
		root := t.TempDir()
		project(t, root, "a", hbEnv, true)
		project(t, root, "b", hbEnv+"_B", false)
		_ = run(t.Context(), []string{"-C", root, "poll"})
		paths := got()
		slices.Sort(paths)
		if want := []string{"GET /ping/a/fail", "GET /ping/b"}; !slices.Equal(paths, want) {
			t.Errorf("받은 요청 = %v, 기대 %v", paths, want)
		}
	})
}

// SIGTERM으로 끝나 취소된 poll도 신호를 보낸다.
func TestSendHeartbeat_CanceledContext(t *testing.T) {
	srv, got := hbReceiver(t, http.StatusOK)
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if err := sendHeartbeat(ctx, srv.URL+"/ping/abc", true); err != nil {
		t.Errorf("오류 = %v", err)
	}
	if want := []string{"GET /ping/abc/fail"}; !slices.Equal(got(), want) {
		t.Errorf("받은 요청 = %v, 기대 %v", got(), want)
	}
}

// 응답하지 않는 수신기가 poll을 붙잡지 않는다. 상한은 SPEC에 적은 10초다.
func TestSendHeartbeat_Timeout(t *testing.T) {
	if heartbeatTimeout != 10*time.Second {
		t.Errorf("신호 상한 = %s, SPEC은 10초", heartbeatTimeout)
	}
	release := make(chan struct{})
	srv := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { <-release }))
	t.Cleanup(srv.Close)
	t.Cleanup(func() { close(release) })
	started := time.Now()
	if err := ping(t.Context(), srv.URL+"/ping/abc", 100*time.Millisecond); err == nil {
		t.Error("응답이 없는데 오류가 없습니다")
	}
	if took := time.Since(started); took > 5*time.Second {
		t.Errorf("상한 100ms인데 %s 걸렸습니다", took)
	}
}
