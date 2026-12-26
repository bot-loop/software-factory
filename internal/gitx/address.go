package gitx

import (
	"encoding/hex"
	"regexp"
	"strings"
)

// address는 스킴으로 시작하는 주소다. git@호스트:경로 꼴과 로컬 경로는 여기에 들지 않는다.
var address = regexp.MustCompile(`^[A-Za-z][A-Za-z0-9+.-]*://`)

// textEnd는 글 속에서 주소가 끝나는 글자다.
const textEnd = " \t\r\n'\"`<>"

// StripUserinfo는 글에 든 주소마다 사용자 이름과 비밀번호를 지운다. ://가 없는 글은 그대로다.
// 글 전체가 주소면 비밀번호에 빈칸이나 따옴표가 그대로 들어 있어도 지운다.
// 비밀번호에 /나 @가 그대로 들어 있을 수 있어 마지막 @까지 지운다. 그래서 사용자 정보가 있는 주소는 경로에 @가 있으면 그 앞이 함께 지워진다.
func StripUserinfo(s string) string {
	var out strings.Builder
	whole := address.MatchString(s)
	for {
		at := strings.Index(s, "://")
		if at < 0 {
			out.WriteString(s)
			return out.String()
		}
		at += len("://")
		out.WriteString(s[:at])
		s = s[at:]
		addr := s
		if end := strings.IndexAny(s, textEnd); end >= 0 && !whole {
			addr = s[:end]
		}
		whole = false
		if strings.ContainsAny(authority(addr), ":@") {
			s = s[strings.LastIndex(addr, "@")+1:]
		}
	}
}

// Credentials는 주소에 든 비밀번호다. 적힌 그대로의 값과, 다르면 % 인코딩을 푼 값을 준다. 없으면 빈 목록이다.
// 비밀번호 없이 사용자 자리만 있으면 토큰으로 보고 그 값을 준다. ssh의 사용자 이름은 계정 이름이라 뺀다.
func Credentials(repo string) []string {
	scheme, rest, ok := strings.Cut(repo, "://")
	if !ok {
		return nil
	}
	user, password, _ := strings.Cut(userinfo(rest), ":")
	value := password
	// x-oauth-basic은 토큰을 사용자 자리에 적을 때 비밀번호 자리를 채우는 고정 글이다
	if (value == "" || value == "x-oauth-basic") && !strings.Contains(strings.ToLower(scheme), "ssh") {
		value = user
	}
	if value == "" {
		return nil
	}
	if plain := unescape(value); plain != value {
		return []string{value, plain}
	}
	return []string{value}
}

// authority는 스킴을 뗀 주소에서 경로 앞까지다.
func authority(rest string) string {
	if end := strings.IndexAny(rest, "/?#"); end >= 0 {
		return rest[:end]
	}
	return rest
}

// userinfo는 스킴을 뗀 주소의 사용자 정보다. 비밀번호에 /, ?, #가 그대로 들어 있으면 그 앞이 포트 자리에 온다.
// 포트가 수가 아니면 마지막 @까지를 사용자 정보로 본다.
func userinfo(rest string) string {
	head := authority(rest)
	if at := strings.LastIndex(head, "@"); at >= 0 {
		return head[:at]
	}
	_, port, _ := strings.Cut(head, ":")
	if at := strings.LastIndex(rest, "@"); at >= 0 && !strings.HasPrefix(head, "[") && strings.Trim(port, "0123456789") != "" {
		return rest[:at]
	}
	return ""
}

// unescape는 % 인코딩을 푼다. git처럼 잘못된 자리는 그대로 둔다.
func unescape(s string) string {
	var out strings.Builder
	for i := 0; i < len(s); i++ {
		if s[i] == '%' && i+2 < len(s) {
			if b, err := hex.DecodeString(s[i+1 : i+3]); err == nil {
				out.WriteByte(b[0])
				i += 2
				continue
			}
		}
		out.WriteByte(s[i])
	}
	return out.String()
}
