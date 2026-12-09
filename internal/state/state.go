// Package state는 일감별로 마지막에 알린 사유를 파일에 남긴다.
package state

import (
	"encoding/json"
	"errors"
	"io/fs"
	"os"
	"path/filepath"
)

// File은 JSON 파일 하나에 일감 ID → 마지막 사유를 둔다.
type File struct {
	Path string
}

// FirstTime은 이 일감에 이 사유를 처음 알리는지 답하고, 처음이면 기록한다.
func (f File) FirstTime(taskID, reason string) (bool, error) {
	seen := map[string]string{}
	raw, err := os.ReadFile(f.Path)
	switch {
	case errors.Is(err, fs.ErrNotExist):
	case err != nil:
		return true, err
	default:
		if err := json.Unmarshal(raw, &seen); err != nil {
			return true, err
		}
	}
	if seen[taskID] == reason {
		return false, nil
	}
	seen[taskID] = reason
	out, err := json.MarshalIndent(seen, "", "  ")
	if err != nil {
		return true, err
	}
	if err := os.MkdirAll(filepath.Dir(f.Path), 0o755); err != nil {
		return true, err
	}
	return true, os.WriteFile(f.Path, out, 0o644)
}
