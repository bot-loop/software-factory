//! 페이지 검색. 낱말을 글자 그대로 찾고 형태소는 나누지 않는다. 파일은 `Store`로만 읽는다.

use std::cmp::Reverse;
use std::path::Path;

use crate::lint::{glob_md, page_stem};
use crate::pystr::{go_lower, len, nfc, universal_newlines};
use crate::rules::{parse_page, INDEX};
use crate::store::Store;

const MAX_QUERY_CHARS: usize = 200;
const MAX_WORDS: usize = 8;
/// 페이지마다 보여 주는 줄 수.
const LINES: usize = 3;

/// 찾을 낱말. 조합형 소문자이고 겹치지 않는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    words: Vec<String>,
}

impl Query {
    pub fn parse(text: &str) -> Result<Query, String> {
        let chars = len(text);
        if chars > MAX_QUERY_CHARS {
            return Err(format!("query는 {MAX_QUERY_CHARS}자까지임: {chars}자"));
        }
        let given: Vec<&str> = text.split_whitespace().collect();
        if given.is_empty() {
            return Err("query에 찾을 낱말이 없음".to_string());
        }
        if given.len() > MAX_WORDS {
            return Err(format!(
                "query의 낱말은 {MAX_WORDS}개까지임. 넘친 것: {}",
                given[MAX_WORDS..].join(" ")
            ));
        }
        let mut words = Vec::new();
        for word in given.into_iter().map(fold) {
            if !words.contains(&word) {
                words.push(word);
            }
        }
        Ok(Query { words })
    }

    /// 글에 든 낱말의 수.
    fn found_in(&self, folded: &str) -> usize {
        self.words.iter().filter(|w| folded.contains(*w)).count()
    }

    /// 낱말이 나온 횟수의 합.
    fn hits(&self, folded: &str) -> usize {
        self.words.iter().map(|w| folded.matches(w).count()).sum()
    }
}

/// 견줄 때의 꼴. 글자마다 바꾸므로 줄이 그대로 남는다.
fn fold(text: &str) -> String {
    go_lower(&nfc(text))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    All,
    Wiki,
    Norms,
}

impl Scope {
    fn dirs(self) -> &'static [&'static str] {
        match self {
            Scope::All => &["wiki", "norms"],
            Scope::Wiki => &["wiki"],
            Scope::Norms => &["norms"],
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// 제목에 든 낱말 수, 나온 횟수, 경로 차례
    pub pages: Vec<Page>,
    /// 읽지 않은 파일의 경로: 저장소 밖으로 나가는 링크, 파일이 아닌 것, UTF-8이 아닌 것, 읽지 못한 것
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub path: String,
    pub title: String,
    pub superseded: bool,
    /// 글에 나온 횟수. 낱말이 파일 이름에만 있으면 0이다
    pub hits: usize,
    /// 낱말이 하나라도 든 줄. 앞에서부터 셋까지이고 줄을 자르지 않는다
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// 1부터
    pub number: usize,
    pub text: String,
}

/// 낱말이 모두 든 페이지를 찾는다. 목차와 하위 폴더(`norms/runs/`)는 보지 않는다.
pub fn search(st: &dyn Store, root: &Path, q: &Query, scope: Scope) -> Found {
    let mut skipped = Vec::new();
    let mut pages = Vec::new();
    for dir in scope.dirs() {
        for name in glob_md(st, root, dir) {
            let rel = format!("{dir}/{name}");
            if nfc(&rel) == INDEX {
                continue;
            }
            // 이름도 글처럼 저장소가 보여 주는 꼴에서만 찾는다
            let path = st.shown(&nfc(&rel));
            let Some(text) = read(st, root, &root.join(dir).join(&name)) else {
                skipped.push(path);
                continue;
            };
            let title = page_stem(st, &rel);
            pages.extend(look(q, path, title, &text));
        }
    }
    pages.sort_by(|(a_title, a), (b_title, b)| {
        (Reverse(a_title), Reverse(a.hits), &a.path).cmp(&(
            Reverse(b_title),
            Reverse(b.hits),
            &b.path,
        ))
    });
    Found {
        pages: pages.into_iter().map(|(_, page)| page).collect(),
        skipped,
    }
}

fn read(st: &dyn Store, root: &Path, path: &Path) -> Option<String> {
    if st.escapes(root, path) || !st.is_file(path) {
        return None;
    }
    String::from_utf8(st.read(path).ok()?).ok()
}

/// 낱말이 모두 들었으면 제목에 든 낱말 수와 페이지.
fn look(q: &Query, path: String, title: String, text: &str) -> Option<(usize, Page)> {
    let folded_title = fold(&title);
    let folded = fold(&universal_newlines(text));
    let all = |w: &String| folded_title.contains(w) || folded.contains(w);
    if !q.words.iter().all(all) {
        return None;
    }
    let text = nfc(text);
    let shown = universal_newlines(&text);
    let lines = shown
        .split('\n')
        .zip(folded.split('\n'))
        .enumerate()
        .filter(|(_, (_, folded))| q.found_in(folded) > 0)
        .take(LINES)
        .map(|(i, (line, _))| Line {
            number: i + 1,
            text: line.to_string(),
        })
        .collect();
    let page = Page {
        path,
        title,
        superseded: parse_page(&text).is_ok_and(|(meta, _)| meta.superseded()),
        hits: q.hits(&folded),
        lines,
    };
    Some((q.found_in(&folded_title), page))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsio::Disk;
    use crate::store::MemStore;

    fn find(st: &dyn Store, query: &str, scope: Scope) -> Found {
        search(st, Path::new(""), &Query::parse(query).unwrap(), scope)
    }

    fn paths(found: &Found) -> Vec<&str> {
        found.pages.iter().map(|p| p.path.as_str()).collect()
    }

    fn store() -> MemStore {
        let mut st = MemStore::new();
        st.put(
            "wiki/셸 스크립트.md",
            "---\ntitle: 셸 스크립트\nsuperseded_by: 새 셸\n---\n셸은 Dash다\n없음\n셸 셸\nDASH\n셸\n",
        );
        st.put("wiki/새 셸.md", "---\ntitle: 새 셸\n---\n본문\n");
        st.put("wiki/가.md", "dash의 셸\r\n둘째 dash 줄\r\n");
        st.put("wiki/나.md", "dash의 셸\n");
        st.put("wiki/index.md", "셸 dash\n");
        st.put("wiki/글.txt", "셸 dash\n");
        st.put("norms/셸 규범.md", "dash로 씀\n");
        st.put("norms/runs/T-1.md", "셸 dash\n");
        st.put("raw/2026-12-01-a.md", "셸 dash\n");
        st
    }

    #[test]
    fn pages_hold_every_word_and_come_in_order() {
        let st = store();
        // 제목에 든 낱말, 나온 횟수, 경로 차례. 낱말은 제목과 글에 나뉘어 있어도 된다
        let found = find(&st, "셸  DASH 셸", Scope::All);
        assert_eq!(
            paths(&found),
            [
                "wiki/셸 스크립트.md",
                "norms/셸 규범.md",
                "wiki/가.md",
                "wiki/나.md"
            ]
        );
        let hits: Vec<usize> = found.pages.iter().map(|p| p.hits).collect();
        assert_eq!(hits, [8, 1, 3, 2]);
        assert_eq!(
            paths(&find(&st, "dash", Scope::Norms)),
            ["norms/셸 규범.md"]
        );
        assert_eq!(find(&st, "셸", Scope::Wiki).pages.len(), 4);
        assert_eq!(find(&st, "셸 없는말", Scope::All), Found::default());
        // 파일 이름에만 있는 낱말
        let only_name = &find(&st, "규범", Scope::All).pages[0];
        assert_eq!((only_name.hits, only_name.lines.len()), (0, 0));
    }

    #[test]
    fn a_page_shows_three_lines_as_written() {
        let found = find(&store(), "dash 셸", Scope::Wiki);
        let page = &found.pages[0];
        assert_eq!(page.title, "셸 스크립트");
        let line = |number, text: &str| Line {
            number,
            text: text.to_string(),
        };
        assert_eq!(
            page.lines,
            [
                line(2, "title: 셸 스크립트"),
                line(3, "superseded_by: 새 셸"),
                line(5, "셸은 Dash다")
            ]
        );
        assert!(page.superseded);
        assert_eq!(
            found.pages[1].lines,
            [line(1, "dash의 셸"), line(2, "둘째 dash 줄")]
        );
        assert!(!found.pages[1].superseded);
    }

    #[test]
    fn decomposed_names_and_text_match() {
        let decomposed = "\u{1109}\u{1168}\u{11af}";
        assert_eq!(nfc(decomposed), "셸");
        let mut st = MemStore::new();
        st.put(&format!("wiki/{decomposed}.md"), decomposed);
        for query in ["셸", decomposed] {
            let found = find(&st, query, Scope::All);
            assert_eq!(paths(&found), ["wiki/셸.md"]);
            assert_eq!(found.pages[0].lines[0].text, "셸");
        }
    }

    #[test]
    fn queries_are_bounded() {
        let words = |s: &str| Query::parse(s).map(|q| q.words);
        assert_eq!(words(" Ab\tab  셸 "), Ok(vec!["ab".into(), "셸".into()]));
        assert!(words("").is_err());
        assert!(words(" \n").is_err());
        assert!(words(&"가".repeat(200)).is_ok());
        assert!(words(&"가".repeat(201)).is_err());
        assert!(words("1 2 3 4 5 6 7 8").is_ok());
        assert!(words("1 2 3 4 5 6 7 8 9").is_err_and(|e| e.ends_with(": 9")));
    }

    /// 저장소 밖으로 나가는 링크의 글은 결과에 없고 경로만 적힌다.
    #[cfg(unix)]
    #[test]
    fn unreadable_pages_are_reported_not_read() {
        use std::fs;
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(format!("wiki-search-{}", std::process::id()));
        let root = dir.join("repo");
        fs::create_dir_all(root.join("wiki/폴더.md")).unwrap();
        fs::write(dir.join("밖.md"), "낱말").unwrap();
        fs::write(root.join("wiki/안.md"), "낱말").unwrap();
        fs::write(root.join("wiki/깨짐.md"), b"\xff").unwrap();
        symlink(dir.join("밖.md"), root.join("wiki/링크.md")).unwrap();
        symlink("안.md", root.join("wiki/안쪽 링크.md")).unwrap();
        let found = search(&Disk, &root, &Query::parse("낱말").unwrap(), Scope::All);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(paths(&found), ["wiki/안.md", "wiki/안쪽 링크.md"]);
        assert_eq!(
            found.skipped,
            ["wiki/깨짐.md", "wiki/링크.md", "wiki/폴더.md"]
        );
    }
}
