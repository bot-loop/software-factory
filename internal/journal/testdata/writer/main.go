// Command writer는 Rust 쓰기와의 대조용으로 저널을 되풀이해 열고 실행을 넣는다.
// crates/journal/tests/coexist.rs가 JOURNAL_GO_BIN으로 부른다.
//
//	writer <저널> <여는 횟수> <한 번에 넣는 실행 수>
package main

import (
	"errors"
	"fmt"
	"os"
	"strconv"
	"time"

	"software-factory/internal/journal"
)

func main() {
	if err := run(os.Args[1:]); err != nil {
		fmt.Fprintln(os.Stderr, "오류:", err)
		os.Exit(1)
	}
}

func run(args []string) error {
	if len(args) != 3 {
		return errors.New("쓰는 법: writer <저널> <여는 횟수> <한 번에 넣는 실행 수>")
	}
	opens, err := strconv.Atoi(args[1])
	if err != nil {
		return err
	}
	inserts, err := strconv.Atoi(args[2])
	if err != nil {
		return err
	}
	for i := range opens {
		if err := write(args[0], i, inserts); err != nil {
			return fmt.Errorf("%d번째 열기: %w", i+1, err)
		}
	}
	return nil
}

func write(path string, open, inserts int) (err error) {
	j, err := journal.Open(path)
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, j.Close()) }()
	for i := range inserts {
		if _, err := j.Start(fmt.Sprintf("go-%d-%d-%d", os.Getpid(), open, i), "함께 쓰기", false, time.Now()); err != nil {
			return err
		}
	}
	return nil
}
