package main

import (
	"context"
	"errors"
	"os/exec"
	"strings"
	"syscall"
	"time"
)

var commandTimeout = 5 * time.Minute

// commands는 runMarker 바로 다음의 sh 코드 블록만 저장소 맨 위에서 실행한다.
// 표시하지 않은 예시에는 바깥을 바꾸는 명령이 있을 수 있어 실행하지 않고 센다.
func (c *checker) commands() error {
	docs, err := c.documents()
	if err != nil {
		return err
	}
	ran, failed, unmarked := 0, 0, 0
	for _, d := range docs {
		for _, l := range d.blocks {
			switch {
			case l.lang != "sh":
				continue
			case !l.marked:
				unmarked++
				continue
			}
			ran++
			if out, err := c.shell(l.body); err != nil {
				c.printf("실패\t%s:%d\t%v\n%s", d.name, l.no, err, lastLines(out, 40))
				failed++
			}
		}
	}
	c.printf("예시 %d개 실행, 실패 %d개, 표시하지 않은 sh 블록 %d개", ran, failed, unmarked)
	if ran == 0 {
		c.printf("표시한 예시가 없습니다. 실행할 sh 블록 바로 앞 줄에 %s 를 적습니다", runMarker)
		return errFound
	}
	if failed > 0 {
		return errFound
	}
	return nil
}

func (c *checker) shell(script string) (string, error) {
	ctx, cancel := context.WithTimeout(context.Background(), commandTimeout)
	defer cancel()
	cmd := exec.CommandContext(ctx, "sh", "-eu", "-c", script)
	cmd.Dir = c.root
	// 시간이 넘으면 셸이 띄운 프로세스까지 끝낸다
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	cmd.Cancel = func() error { return syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL) }
	cmd.WaitDelay = 10 * time.Second
	out, err := cmd.CombinedOutput()
	if errors.Is(ctx.Err(), context.DeadlineExceeded) {
		err = errors.New("시간 상한을 넘김")
	}
	return string(out), err
}

func lastLines(s string, n int) string {
	lines := strings.Split(strings.TrimRight(s, "\n"), "\n")
	return strings.Join(lines[max(0, len(lines)-n):], "\n")
}
