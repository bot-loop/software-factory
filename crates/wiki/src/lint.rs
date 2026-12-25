//! 점검들. 저장소는 `Store`로만 읽고 쓴다. 원본은 `tools/lint.py`이고 함수 이름과 순서를 그대로 따른다.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use regex::Regex;
use sha2::{Digest, Sha256};

use crate::date::Date;
use crate::difflib;
use crate::pystr::{self, go_lower, nfc, repr, strip};
use crate::rules::*;
use crate::store::{Kind, Store};

/// 파이썬이면 트레이스백으로 끝나는 일(읽지 못함, 글로 풀지 못함). 메시지만 남기고 1로 끝낸다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fatal(pub String);

pub type R<T> = Result<T, Fatal>;

/// 페이지를 읽지 못한 까닭.
enum ReadErr {
    /// 머리말 문제. 점검 대부분은 이것을 건너뛴다(구조 검사가 알린다).
    Front(String),
    /// UTF-8이 아님. 파이썬 `UnicodeDecodeError`이고 `ValueError`의 하나다.
    Decode(Fatal),
    Io(Fatal),
}

fn io_err(e: String) -> Fatal {
    Fatal(e)
}

// ---------------------------------------------------------------- 읽기 도우미

/// 파이썬 `Path.read_text(encoding="utf-8")`. 줄바꿈을 `\n`으로 바꿔 읽는다.
pub fn read_text(st: &dyn Store, path: &Path) -> R<String> {
    let bytes = st.read(path).map_err(io_err)?;
    match String::from_utf8(bytes) {
        Ok(s) => Ok(pystr::universal_newlines(&s)),
        Err(e) => Err(Fatal(format!(
            "{}: UTF-8로 읽지 못합니다 ({})",
            path.display(),
            e.utf8_error()
        ))),
    }
}

/// 파이썬 `read_text(encoding="utf-8", errors="replace")`.
fn read_text_lossy(st: &dyn Store, path: &Path) -> R<String> {
    let bytes = st.read(path).map_err(io_err)?;
    Ok(pystr::universal_newlines(&String::from_utf8_lossy(&bytes)))
}

fn read_utf8(st: &dyn Store, path: &Path) -> Result<String, ReadErr> {
    let bytes = st.read(path).map_err(|e| ReadErr::Io(io_err(e)))?;
    String::from_utf8(bytes).map_err(|e| {
        ReadErr::Decode(Fatal(format!(
            "{}: UTF-8로 읽지 못합니다 ({})",
            path.display(),
            e.utf8_error()
        )))
    })
}

fn read_page_raw(st: &dyn Store, path: &Path) -> Result<(Meta, String), ReadErr> {
    parse_page(&nfc(&read_utf8(st, path)?)).map_err(ReadErr::Front)
}

/// 페이지를 읽는다. 머리말 문제는 None(건너뜀)이고 읽지 못한 것은 오류다.
fn load(st: &dyn Store, path: &Path) -> R<Option<(Meta, String)>> {
    match read_page_raw(st, path) {
        Ok(p) => Ok(Some(p)),
        Err(ReadErr::Front(_)) => Ok(None),
        Err(ReadErr::Decode(f) | ReadErr::Io(f)) => Err(f),
    }
}

/// 파이썬 `Path.stem`(이름이 `.md`로 끝나는 파일만 쓴다).
pub fn stem(name: &str) -> &str {
    if name == ".md" {
        name
    } else {
        name.strip_suffix(".md").unwrap_or(name)
    }
}

fn sha256(st: &dyn Store, path: &Path) -> R<String> {
    let bytes = st.original(path).map_err(io_err)?;
    let digest = Sha256::digest(&bytes);
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// `d/` 바로 아래의 `*.md` 항목 이름(정렬). 폴더나 깨진 링크도 이름이 맞으면 든다.
pub(crate) fn glob_md(st: &dyn Store, root: &Path, d: &str) -> Vec<String> {
    let mut names: Vec<String> = st
        .list(&root.join(d))
        .into_iter()
        .map(|e| e.name)
        .filter(|n| n.ends_with(".md"))
        .collect();
    names.sort();
    names
}

/// `d/` 바로 아래의 페이지 경로(`d/이름.md`). 목차는 머리말이 있어도 페이지가 아니다.
fn page_files(st: &dyn Store, root: &Path, d: &str) -> Vec<String> {
    glob_md(st, root, d)
        .into_iter()
        .map(|n| format!("{d}/{n}"))
        .filter(|rel| nfc(rel) != INDEX)
        .collect()
}

fn norm_files(st: &dyn Store, root: &Path) -> Vec<String> {
    glob_md(st, root, "norms")
        .into_iter()
        .map(|n| format!("norms/{n}"))
        .collect()
}

fn name_of(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// 페이지의 제목. 읽은 글의 제목이나 링크와 견주므로 이름도 읽은 글과 같은 꼴로 바꾼다.
pub(crate) fn page_stem(st: &dyn Store, rel: &str) -> String {
    stem(name_of(&st.shown(&nfc(rel)))).to_string()
}

fn walk(st: &dyn Store, root: &Path, dir: &str, out: &mut Vec<(Vec<String>, Kind)>) {
    for e in st.list(&root.join(dir)) {
        let rel = format!("{dir}/{}", e.name);
        out.push((rel.split('/').map(str::to_string).collect(), e.kind));
        if e.kind == Kind::Dir {
            walk(st, root, &rel, out);
        }
    }
}

/// raw/ 아래의 파일. 점으로 시작하는 파일은 원본으로 세지 않는다.
pub fn raw_files(st: &dyn Store, root: &Path) -> Vec<String> {
    if !st.is_dir(&root.join("raw")) {
        return Vec::new();
    }
    let mut all = Vec::new();
    walk(st, root, "raw", &mut all);
    let mut names: Vec<String> = all
        .into_iter()
        .filter(|(parts, kind)| {
            let name = parts.last().map_or("", String::as_str);
            *kind == Kind::File
                && !name.starts_with('.')
                && !(parts.len() == 2 && RAW_EXEMPT.contains(&name))
        })
        .map(|(parts, _)| parts.join("/"))
        .collect();
    names.sort();
    names
}

pub fn read_manifest(st: &dyn Store, root: &Path) -> R<BTreeMap<String, String>> {
    let path = root.join(MANIFEST);
    let mut entries = BTreeMap::new();
    if !st.exists(&path) {
        return Ok(entries);
    }
    for line in pystr::splitlines(&read_text(st, &path)?) {
        if !strip(line).is_empty() {
            let (digest, name) = match line.split_once("  ") {
                Some((d, n)) => (d, n),
                None => (line, ""),
            };
            entries.insert(name.to_string(), digest.to_string());
        }
    }
    Ok(entries)
}

pub fn read_retired(st: &dyn Store, root: &Path) -> R<(Terms, Vec<String>)> {
    let path = root.join(RETIRED);
    if !st.exists(&path) {
        return Ok((Vec::new(), Vec::new()));
    }
    Ok(parse_retired(&read_text(st, &path)?))
}

/// 목록에 없는 원본을 등록할 수 있는 것과 이름이 규칙과 달라 등록하지 않는 것으로 나눈다.
pub fn unregistered(st: &dyn Store, root: &Path) -> R<(Vec<String>, Vec<String>)> {
    let known = read_manifest(st, root)?;
    let new: Vec<String> = raw_files(st, root)
        .into_iter()
        .filter(|n| !known.contains_key(n))
        .collect();
    let (ok, bad) = new.into_iter().partition(|n| registrable(n));
    Ok((ok, bad))
}

fn read_raw(st: &dyn Store, root: &Path, name: &str) -> R<String> {
    read_text_lossy(st, &root.join(name))
}

pub fn raw_leaks(st: &dyn Store, root: &Path) -> R<Vec<String>> {
    let (new, _) = unregistered(st, root)?;
    let mut out = Vec::new();
    for name in new {
        let hits = secret_hits(&read_raw(st, root, &name)?);
        out.extend(leak_lines(&name, &hits, 1));
    }
    Ok(out)
}

/// 목록에 없고 이름이 규칙에 맞고 비밀값으로 보이는 글자가 없는 원본만 덧붙인다.
pub fn add_raw(st: &mut dyn Store, root: &Path) -> R<Vec<String>> {
    let mut new = Vec::new();
    for name in unregistered(st, root)?.0 {
        if secret_hits(&read_raw(st, root, &name)?).is_empty() {
            new.push(name);
        }
    }
    if !new.is_empty() {
        inside(st, root, &root.join("raw"))?;
        let mut text = String::new();
        for name in &new {
            text.push_str(&format!("{}  {name}\n", sha256(st, &root.join(name))?));
        }
        st.append(&root.join(MANIFEST), text.as_bytes())
            .map_err(io_err)?;
    }
    Ok(new)
}

/// 기록 파일에서 아직 원본으로 들여오지 않은 기록과 그 기록이 시작하는 줄 번호(1부터).
pub fn new_records(
    st: &dyn Store,
    root: &Path,
    src_name: &str,
    src: &Path,
) -> R<Vec<(usize, String)>> {
    let earlier = Regex::new(&format!(
        r"^raw/\d{{4}}-\d{{2}}-\d{{2}}{}{}(-\d+)?\.md\z",
        regex::escape(RUN_RAW),
        regex::escape(&nfc(stem(src_name)))
    ))
    .map_err(|e| Fatal(e.to_string()))?;
    let mut seen: HashSet<String> = HashSet::new();
    for name in read_manifest(st, root)?.keys() {
        if earlier.is_match(name) && st.is_file(&root.join(name)) {
            for record in split_records(&read_text(st, &root.join(name))?) {
                seen.insert(strip(record).to_string());
            }
        }
    }
    let mut new = Vec::new();
    let mut line = 1;
    for record in split_records(&read_text(st, src)?) {
        if !strip(record).is_empty() && !seen.contains(strip(record)) {
            new.push((line, record.to_string()));
        }
        line += record.matches('\n').count();
    }
    Ok(new)
}

/// 실행 기록 원본의 리뷰 지적 지문과 지적 글.
pub fn finding_runs(
    st: &dyn Store,
    root: &Path,
) -> R<(FindingRuns, BTreeMap<String, Vec<String>>)> {
    let mut runs = FindingRuns::new();
    let mut issues = BTreeMap::new();
    for name in raw_files(st, root) {
        let Some(group) = run_raw_stem(&name) else {
            continue;
        };
        if !st.is_file(&root.join(&name)) {
            continue;
        }
        let text = read_text(st, &root.join(&name))?;
        collect_findings(&name, &group, &text, &mut runs, &mut issues);
    }
    Ok((runs, issues))
}

/// `Path.as_posix()`로 찍히는 폴더 글과 이름을 잇는다.
pub fn posix_join(dir: &str, name: &str) -> String {
    let absolute = dir.starts_with('/');
    let parts: Vec<&str> = dir
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    let mut s = String::new();
    if absolute {
        s.push('/');
    }
    for p in parts {
        s.push_str(p);
        s.push('/');
    }
    s.push_str(name);
    s
}

// ---------------------------------------------------------------- 폐기 후보

pub fn retire_candidates(
    st: &dyn Store,
    root: &Path,
    used: Option<&HashSet<String>>,
    today: Date,
    days: i128,
) -> R<Vec<String>> {
    let mut reasons: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut add = |line: &str| {
        let (rel, why) = match line.split_once(": ") {
            Some((a, b)) => (a, b),
            None => (line, ""),
        };
        reasons
            .entry(rel.to_string())
            .or_default()
            .push(why.to_string());
    };
    for line in weak_norms(st, root)? {
        add(&line);
    }
    if let Some(used) = used {
        for line in unused_norms(st, root, used, today, days)? {
            add(&line);
        }
    }
    let (runs, _) = finding_runs(st, root)?;
    for rel in norm_files(st, root) {
        // 머리말과 승인 날짜 문제는 check가 알린다. 글로 읽지 못하는 것도 같다
        let (meta, body) = match read_page_raw(st, &root.join(&rel)) {
            Ok(p) => p,
            Err(ReadErr::Front(_) | ReadErr::Decode(_)) => continue,
            Err(ReadErr::Io(f)) => return Err(f),
        };
        let approved = meta.text("approved_on").to_string();
        if Date::from_iso(&approved).is_none() {
            continue;
        }
        if meta.superseded() {
            continue;
        }
        let rel = nfc(&rel);
        for (key, found) in &runs {
            if !mentions_key(&body, key) {
                continue;
            }
            let after = found.values().filter(|(_, d)| *d > approved).count();
            if after > 0 {
                add(&format!(
                    "{rel}: 승인({approved}) 뒤에도 본문의 지문 {key}의 리뷰 지적이 실행 {after}개에서 다시 나왔습니다"
                ));
            }
        }
    }
    let mut found = Vec::new();
    for (rel, whys) in &reasons {
        found.push(format!("{rel}: 폐기 후보"));
        found.extend(whys.iter().map(|w| format!("  - {w}")));
    }
    if !found.is_empty() {
        found.push("효과는 factory replay로 이 규범을 뺀 쪽과 견줘 확정합니다. 지우거나 고치는 것은 사람이 합니다".to_string());
    }
    Ok(found)
}

pub fn repeated_findings(st: &dyn Store, root: &Path, least: usize) -> R<Vec<String>> {
    let (runs, issues) = finding_runs(st, root)?;
    let mut parts = Vec::new();
    for d in PAGE_DIRS {
        for rel in page_files(st, root, d) {
            parts.push(read_text(st, &root.join(rel))?);
        }
    }
    let written = parts.join("\n");
    let mut found = Vec::new();
    for (key, runs_of) in &runs {
        if runs_of.len() < least || written.contains(key.as_str()) {
            continue;
        }
        let sources: BTreeSet<&str> = runs_of.values().map(|(n, _)| n.as_str()).collect();
        let texts = &issues[key];
        let paths: BTreeSet<String> = texts.iter().flat_map(|t| issue_paths(t)).collect();
        found.push(format!(
            "지문 {key}: 다른 실행 {}개에서 나온 리뷰 지적인데 다룬 페이지가 없습니다",
            runs_of.len()
        ));
        found.push(format!(
            "  원본: {}",
            sources.into_iter().collect::<Vec<_>>().join(", ")
        ));
        if !paths.is_empty() {
            found.push(format!(
                "  경로: {}",
                paths.into_iter().collect::<Vec<_>>().join(", ")
            ));
        }
        found.push(format!("  예: {}", pystr::head(&texts[0], 300)));
    }
    Ok(found)
}

pub fn run_leaks(st: &dyn Store, root: &Path, runs: &str) -> R<Vec<String>> {
    let mut out = Vec::new();
    for name in glob_md_in(st, Path::new(runs)) {
        let src = Path::new(runs).join(&name);
        for (first, record) in new_records(st, root, &name, &src)? {
            let hits = secret_hits(&record);
            out.extend(leak_lines(&posix_join(runs, &name), &hits, first));
        }
    }
    Ok(out)
}

/// 아무 폴더 바로 아래의 `*.md` 이름(정렬).
fn glob_md_in(st: &dyn Store, dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = st
        .list(dir)
        .into_iter()
        .map(|e| e.name)
        .filter(|n| n.ends_with(".md"))
        .collect();
    names.sort();
    names
}

/// 저장소 안의 폴더로 적은 것이 링크를 거쳐 밖으로 나가면 오류다. 부른 사람이 직접 적은 바깥 폴더는 받는다.
fn inside(st: &dyn Store, root: &Path, dir: &Path) -> R<()> {
    if st.escapes(root, dir) {
        return Err(Fatal(format!(
            "{}: 심볼릭 링크를 거쳐 저장소 밖으로 나가는 폴더는 쓰지 않습니다",
            dir.display()
        )));
    }
    Ok(())
}

/// 새 기록을 원본으로 들여와 등록한다.
pub fn collect_runs(st: &mut dyn Store, root: &Path, runs: &str, today: &str) -> R<Vec<String>> {
    // 링크는 저장소 밖의 파일을 원본으로 들여올 수 있다. 하나라도 있으면 아무것도 쓰기 전에 멈춘다
    inside(st, root, &root.join("raw"))?;
    inside(st, root, Path::new(runs))?;
    for name in glob_md_in(st, Path::new(runs)) {
        let src = Path::new(runs).join(&name);
        if st.is_link(&src) {
            return Err(Fatal(format!(
                "{}: 심볼릭 링크인 실행 기록은 들여오지 않습니다",
                src.display()
            )));
        }
    }
    for name in glob_md_in(st, Path::new(runs)) {
        let src = Path::new(runs).join(&name);
        let s = nfc(stem(&name));
        let new: Vec<String> = new_records(st, root, &name, &src)?
            .into_iter()
            .map(|(_, r)| r)
            .collect();
        if new.is_empty() || new.iter().any(|r| !secret_hits(r).is_empty()) {
            continue;
        }
        let mut dst = root.join("raw").join(format!("{today}{RUN_RAW}{s}.md"));
        let mut n = 2;
        while st.exists(&dst) {
            dst = root.join("raw").join(format!("{today}{RUN_RAW}{s}-{n}.md"));
            n += 1;
        }
        st.write(&dst, new.concat().as_bytes()).map_err(io_err)?;
    }
    add_raw(st, root)
}

// ---------------------------------------------------------------- 점검들

/// 어느 페이지의 sources에도 없는 원본.
pub fn uncited(st: &dyn Store, root: &Path) -> R<Vec<String>> {
    let mut cited: HashSet<String> = HashSet::new();
    for d in PAGE_DIRS {
        for rel in page_files(st, root, d) {
            if let Some((meta, _)) = load(st, &root.join(rel))? {
                cited.extend(meta.list("sources").iter().cloned());
            }
        }
    }
    Ok(raw_files(st, root)
        .into_iter()
        .filter(|n| !cited.contains(n))
        .collect())
}

/// 근거로 삼은 관찰 페이지가 승인한 날 뒤에 고쳐진 규범.
pub fn stale_norms(st: &dyn Store, root: &Path) -> R<Vec<String>> {
    let mut changed: HashMap<String, String> = HashMap::new();
    for rel in page_files(st, root, "wiki") {
        if let Some((meta, _)) = load(st, &root.join(&rel))? {
            changed.insert(nfc(&rel), meta.text("updated").to_string());
        }
    }
    let mut found = Vec::new();
    for rel in norm_files(st, root) {
        let Some((meta, _)) = load(st, &root.join(&rel))? else {
            continue;
        };
        let approved = meta.text("approved_on");
        if meta.superseded() || !is_date_shape(approved) {
            continue;
        }
        let rel = nfc(&rel);
        for src in meta.list("sources") {
            let upd = changed.get(src).map_or("", String::as_str);
            if is_date_shape(upd) && upd > approved {
                found.push(format!("{rel}: 근거 {src}가 승인한 날({approved}) 뒤인 {upd}에 고쳐졌습니다. 규범을 다시 읽고 approved_on을 고치세요"));
            }
        }
    }
    Ok(found)
}

pub fn unused_norms(
    st: &dyn Store,
    root: &Path,
    used: &HashSet<String>,
    today: Date,
    days: i128,
) -> R<Vec<String>> {
    let names: HashSet<String> = used.iter().map(|n| nfc(strip(n))).collect();
    let mut found = Vec::new();
    for rel in norm_files(st, root) {
        let Some((meta, _)) = load(st, &root.join(&rel))? else {
            continue;
        };
        if meta.superseded() || names.contains(&nfc(name_of(&rel))) {
            continue;
        }
        let Some(approved) = Date::from_iso(meta.text("approved_on")) else {
            continue;
        };
        if i128::from(today.days_since(&approved)) >= days {
            found.push(format!(
                "{}: 지난 {days}일의 사용 기록에 없습니다 (승인 {approved}). 제목을 일감 글에 나올 낱말로 바꾸거나 superseded_by로 대체 표시를 하세요",
                nfc(&rel)
            ));
        }
    }
    Ok(found)
}

pub fn overdue(st: &dyn Store, root: &Path, today: Date) -> R<Vec<String>> {
    let mut found = Vec::new();
    for d in PAGE_DIRS {
        for rel in page_files(st, root, d) {
            let Some((meta, _)) = load(st, &root.join(&rel))? else {
                continue;
            };
            if meta.superseded() {
                continue;
            }
            let due = meta.text("review_after");
            if !(is_date_shape(due) && on_calendar(due)) {
                continue;
            }
            let Some(due) = Date::from_iso(due) else {
                continue;
            };
            if due <= today {
                found.push(format!(
                    "{}: 재확인 기한({due})이 지났습니다. 원본과 바깥 사정이 바뀌었는지 다시 확인하고 review_after를 새 날짜로 고치세요",
                    nfc(&rel)
                ));
            }
        }
    }
    Ok(found)
}

pub fn read_reading(st: &dyn Store, root: &Path) -> R<(HashMap<String, String>, Vec<String>)> {
    let mut ways = HashMap::new();
    let mut first: HashMap<String, usize> = HashMap::new();
    let mut problems = Vec::new();
    let path = root.join(READING);
    if !st.exists(&path) {
        return Ok((ways, problems));
    }
    let present: HashSet<String> = raw_files(st, root).iter().map(|n| nfc(n)).collect();
    for (i, line) in pystr::splitlines(&read_text(st, &path)?)
        .into_iter()
        .enumerate()
    {
        let n = i + 1;
        if strip(line).is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, arrow, way) = match line.split_once("->") {
            Some((a, b)) => (strip(a), true, strip(b)),
            None => (strip(line), false, ""),
        };
        let name = nfc(name);
        if !(arrow && !name.is_empty() && !way.is_empty()) {
            problems.push(format!(
                "{READING}: {n}번째 줄이 `raw/파일.md -> 읽은 방식` 모양이 아닙니다: {}",
                repr(line)
            ));
        } else if !READ_WAYS.contains(&way) {
            problems.push(format!(
                "{READING}: {n}번째 줄의 읽은 방식 {}은 {} 가운데 하나여야 합니다",
                repr(way),
                READ_WAYS.join(", ")
            ));
        } else if !present.contains(&name) {
            problems.push(format!("{READING}: {n}번째 줄의 원본 {name}가 없습니다"));
        } else if let Some(f) = first.get(&name) {
            problems.push(format!(
                "{READING}: {n}번째 줄의 원본 {name}는 {f}번째 줄에 이미 있습니다. 한 줄만 남기세요"
            ));
        } else {
            ways.insert(name.clone(), way.to_string());
            first.insert(name, n);
        }
    }
    Ok((ways, problems))
}

pub fn weak_norms(st: &dyn Store, root: &Path) -> R<Vec<String>> {
    let (ways, mut problems) = read_reading(st, root)?;
    let mut page_sources: HashMap<String, Vec<String>> = HashMap::new();
    for rel in page_files(st, root, "wiki") {
        let Some((meta, _)) = load(st, &root.join(&rel))? else {
            continue;
        };
        if !meta.list("sources").is_empty() {
            page_sources.insert(nfc(&rel), meta.list("sources").to_vec());
        }
    }
    for rel in norm_files(st, root) {
        let Some((meta, _)) = load(st, &root.join(&rel))? else {
            continue;
        };
        if meta.superseded() {
            continue;
        }
        let srcs = meta.list("sources");
        if srcs
            .iter()
            .any(|s| s.starts_with("wiki/") && !page_sources.contains_key(s))
        {
            continue;
        }
        let mut ends: BTreeSet<String> = BTreeSet::new();
        for src in srcs {
            if src.starts_with("wiki/") {
                ends.extend(page_sources.get(src).cloned().unwrap_or_default());
            } else {
                ends.insert(src.clone());
            }
        }
        let weak = |name: &String| {
            ways.get(name)
                .is_some_and(|w| WEAK_WAYS.contains(&w.as_str()))
        };
        if !ends.is_empty() && ends.iter().all(weak) {
            let listed: Vec<String> = ends.iter().map(|n| format!("{n} {}", ways[n])).collect();
            problems.push(format!(
                "{}: 근거 원본이 모두 약한 방식으로 읽은 것입니다 ({}). 원문을 읽은 원본을 근거에 더하거나 규범을 다시 보세요",
                nfc(&rel),
                listed.join(", ")
            ));
        }
    }
    Ok(problems)
}

pub fn conflicts(st: &dyn Store, root: &Path) -> R<(Vec<String>, Vec<String>)> {
    let mut pages = Vec::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for rel in page_files(st, root, "wiki") {
        let Some((meta, body)) = load(st, &root.join(&rel))? else {
            continue;
        };
        if meta.superseded() {
            continue;
        }
        let rel = nfc(&rel);
        let items = section_items(&body, CONFLICTS);
        pages.extend(
            items
                .iter()
                .map(|i| format!("{rel}: {CONFLICTS}: {}", short(i))),
        );
        if !items.is_empty() {
            counts.insert(rel, items.len());
        }
    }
    let mut norms = Vec::new();
    for rel in norm_files(st, root) {
        let Some((meta, _)) = load(st, &root.join(&rel))? else {
            continue;
        };
        if meta.superseded() {
            continue;
        }
        let rel = nfc(&rel);
        for src in meta.list("sources") {
            if let Some(c) = counts.get(src) {
                norms.push(format!("{rel}: 근거 {src}에 {CONFLICTS} {c}건이 열려 있습니다. 규범이 어느 쪽을 따르는지 사람이 확인하세요"));
            }
        }
    }
    Ok((pages, norms))
}

pub fn candidates(st: &dyn Store, root: &Path) -> R<(Vec<String>, Vec<String>)> {
    let mut items: Vec<(String, String, HashSet<String>)> = Vec::new();
    let mut sources: HashMap<String, HashSet<String>> = HashMap::new();
    for rel in page_files(st, root, "wiki") {
        let Some((meta, body)) = load(st, &root.join(&rel))? else {
            continue;
        };
        if meta.superseded() {
            continue;
        }
        let rel = nfc(&rel);
        sources.insert(rel.clone(), meta.list("sources").iter().cloned().collect());
        for item in section_items(&body, CANDIDATES) {
            let g = grams(&item, 2);
            items.push((rel.clone(), item, g));
        }
    }
    let mut group: Vec<usize> = (0..items.len()).collect();
    fn head(group: &[usize], mut i: usize) -> usize {
        while group[i] != i {
            i = group[i];
        }
        i
    }
    for i in 0..items.len() {
        for j in (i + 1)..items.len() {
            if items[i].0 != items[j].0 && jaccard(&items[i].2, &items[j].2) >= CANDIDATE_SIMILARITY
            {
                let (hi, hj) = (head(&group, i), head(&group, j));
                group[hj] = hi;
            }
        }
    }
    let mut members: Vec<(usize, Vec<usize>)> = Vec::new();
    for i in 0..items.len() {
        let h = head(&group, i);
        match members.iter_mut().find(|(k, _)| *k == h) {
            Some((_, v)) => v.push(i),
            None => members.push((h, vec![i])),
        }
    }
    let (mut ready, mut rest) = (Vec::new(), Vec::new());
    for (_, found) in members {
        let pages: Vec<String> = found
            .iter()
            .map(|&i| items[i].0.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if pages.len() < 2 {
            continue;
        }
        let (where_, first) = (pages.join(", "), short(&items[found[0]].1));
        let mut disjoint = false;
        for a in 0..pages.len() {
            for b in (a + 1)..pages.len() {
                if sources[&pages[a]].is_disjoint(&sources[&pages[b]]) {
                    disjoint = true;
                }
            }
        }
        if disjoint {
            ready.push(format!("{where_}: 비슷한 규범 후보 {}건이 서로 다른 원본에서 나왔습니다. 규범으로 올릴지 사람이 보세요: {first}", found.len()));
        } else {
            rest.push(format!("{where_}: 비슷한 규범 후보 {}건. 근거 원본이 겹쳐 서로 다른 원본으로 세지 않습니다: {first}", found.len()));
        }
    }
    Ok((ready, rest))
}

pub fn compression(st: &dyn Store, root: &Path) -> R<(Vec<String>, String)> {
    let mut over = Vec::new();
    let (mut pages, mut page_bytes) = (0usize, 0u64);
    let mut used: BTreeSet<String> = BTreeSet::new();
    for rel in page_files(st, root, "wiki") {
        let path = root.join(&rel);
        let Some((meta, _)) = load(st, &path)? else {
            continue;
        };
        let mut present = Vec::new();
        for src in meta.list("sources") {
            let p = root.join(src);
            if st.is_file(&p) && st.size(&p).map_err(io_err)? > 0 {
                present.push(src.clone());
            }
        }
        if meta.superseded() || present.is_empty() {
            continue;
        }
        let size = st.original(&path).map_err(io_err)?.len() as u64;
        let mut raw = 0u64;
        for src in &present {
            raw += st.original(&root.join(src)).map_err(io_err)?.len() as u64;
        }
        pages += 1;
        page_bytes += size;
        used.extend(present);
        if size as f64 / raw as f64 > MAX_SUMMARY_RATIO {
            over.push(format!(
                "{}: 페이지가 {size}바이트로 근거 원본 합({raw}바이트)보다 큽니다 (비율 {:.2}). 요약이 원본보다 길면 줄이세요",
                nfc(&rel),
                size as f64 / raw as f64
            ));
        }
    }
    let mut raw_bytes = 0u64;
    for src in &used {
        raw_bytes += st.original(&root.join(src)).map_err(io_err)?.len() as u64;
    }
    let ratio = if raw_bytes > 0 {
        page_bytes as f64 / raw_bytes as f64
    } else {
        0.0
    };
    Ok((
        over,
        format!(
            "wiki/: 관찰 페이지 {pages}개 합 {page_bytes}바이트, 근거 원본 {}개 합 {raw_bytes}바이트 (비율 {ratio:.2})",
            used.len()
        ),
    ))
}

pub fn similar_pages(st: &dyn Store, root: &Path) -> R<Vec<String>> {
    let mut pages: Vec<(String, String, HashSet<String>)> = Vec::new();
    for d in PAGE_DIRS {
        for rel in page_files(st, root, d) {
            let Some((meta, body)) = load(st, &root.join(&rel))? else {
                continue;
            };
            if !meta.superseded() {
                pages.push((nfc(&rel), page_stem(st, &rel), grams(&body, 3)));
            }
        }
    }
    pages.sort_by(|a, b| a.0.cmp(&b.0));
    let mut found = Vec::new();
    for i in 0..pages.len() {
        for j in (i + 1)..pages.len() {
            let ((a, a_title, a_body), (b, b_title, b_body)) = (&pages[i], &pages[j]);
            let body = jaccard(a_body, b_body);
            if body >= SIMILAR_BODY {
                found.push(format!("{a}: {b}와 본문이 비슷합니다 (3글자 조각 겹침 {body:.2}). 한 주제면 합치거나 superseded_by로 대체 표시를 하세요"));
            }
            let title = difflib::ratio(a_title, b_title);
            if title >= SIMILAR_TITLE {
                found.push(format!(
                    "{a}: {b}와 제목이 비슷합니다 (비율 {title:.2}). 같은 주제인지 확인하세요"
                ));
            }
        }
    }
    Ok(found)
}

fn linked_titles(st: &dyn Store, root: &Path) -> R<HashSet<String>> {
    let mut found = HashSet::new();
    for d in PAGE_DIRS {
        for rel in page_files(st, root, d) {
            let Some((meta, body)) = load(st, &root.join(&rel))? else {
                continue;
            };
            if !meta.superseded() {
                let me = page_stem(st, &rel);
                found.extend(links(&body).into_iter().filter(|n| *n != me));
            }
        }
    }
    Ok(found)
}

pub fn orphans(st: &dyn Store, root: &Path) -> R<Vec<String>> {
    let linked = linked_titles(st, root)?;
    let mut found = Vec::new();
    for rel in page_files(st, root, "wiki") {
        let Some((meta, _)) = load(st, &root.join(&rel))? else {
            continue;
        };
        let title = page_stem(st, &rel);
        if !meta.superseded() && !linked.contains(&title) {
            found.push(format!(
                "{}: 목차 말고 이 페이지를 가리키는 페이지가 없습니다. 관련 페이지에서 [[{title}]]로 잇거나 superseded_by로 대체 표시를 하세요",
                nfc(&rel)
            ));
        }
    }
    Ok(found)
}

pub fn cold(st: &dyn Store, root: &Path, today: Date, days: i128) -> R<Vec<String>> {
    let linked = linked_titles(st, root)?;
    let mut cited: HashSet<String> = HashSet::new();
    for rel in norm_files(st, root) {
        if let Some((meta, _)) = load(st, &root.join(&rel))? {
            if !meta.superseded() {
                cited.extend(meta.list("sources").iter().cloned());
            }
        }
    }
    let mut found = Vec::new();
    for rel in page_files(st, root, "wiki") {
        let Some((meta, _)) = load(st, &root.join(&rel))? else {
            continue;
        };
        let nrel = nfc(&rel);
        let updated = meta.text("updated");
        if meta.superseded() || linked.contains(&page_stem(st, &rel)) || cited.contains(&nrel) {
            continue;
        }
        if !(is_date_shape(updated) && on_calendar(updated)) {
            continue;
        }
        let Some(d) = Date::from_iso(updated) else {
            continue;
        };
        if i128::from(today.days_since(&d)) >= days {
            found.push(format!("{nrel}: {days}일 이상 고치지 않았고(updated {updated}) 목차 말고 가리키는 페이지도 근거로 삼은 규범도 없습니다. 아직 맞는지 보고 고치거나 superseded_by로 대체 표시를 하세요"));
        }
    }
    Ok(found)
}

pub fn newer_sources(st: &dyn Store, root: &Path) -> R<Vec<String>> {
    let mut texts: Vec<(String, String)> = Vec::new();
    for name in raw_files(st, root) {
        if registrable(&nfc(&name)) {
            let bytes = st.read(&root.join(&name)).map_err(io_err)?;
            let Ok(text) = String::from_utf8(bytes) else {
                continue;
            };
            let key = nfc(&name);
            let val = go_lower(&nfc(&text));
            match texts.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = val,
                None => texts.push((key, val)),
            }
        }
    }
    let mut found = Vec::new();
    for rel in page_files(st, root, "wiki") {
        let Some((meta, _)) = load(st, &root.join(&rel))? else {
            continue;
        };
        let (title, updated) = (page_stem(st, &rel), meta.text("updated"));
        if meta.superseded()
            || pystr::len(&title) < MIN_NORM_TITLE
            || !(is_date_shape(updated) && on_calendar(updated))
        {
            continue;
        }
        let nrel = nfc(&rel);
        let lowered = go_lower(&title);
        for (name, text) in &texts {
            let date: String = name.chars().skip(4).take(10).collect();
            if date.as_str() > updated
                && !meta.list("sources").contains(name)
                && text.contains(&lowered)
            {
                found.push(format!("{nrel}: 페이지보다 나중에 들어온 원본 {name}가 제목 「{title}」을 언급합니다 (updated {updated}). 새 원본이 이 페이지의 내용을 바꾸는지 보고, 반영하면 sources와 updated를 고치세요"));
            }
        }
    }
    Ok(found)
}

pub fn superseded(st: &dyn Store, root: &Path) -> R<(Vec<String>, Vec<String>)> {
    let mut pages: Vec<(String, String, Meta, String)> = Vec::new(); // (제목, 경로, 머리말, 본문)
    for d in PAGE_DIRS {
        for rel in page_files(st, root, d) {
            let Some((meta, body)) = load(st, &root.join(&rel))? else {
                continue;
            };
            let title = page_stem(st, &rel);
            if !pages.iter().any(|p| p.0 == title) {
                pages.push((title, nfc(&rel), meta, body));
            }
        }
    }
    let by_title: HashMap<&str, usize> = pages
        .iter()
        .enumerate()
        .map(|(i, p)| (p.0.as_str(), i))
        .collect();
    let mut order: Vec<usize> = (0..pages.len()).collect();
    order.sort_by(|&a, &b| pages[a].1.cmp(&pages[b].1));
    let (mut history, mut missing) = (Vec::new(), Vec::new());
    for i in order {
        let (title, rel, meta, _) = &pages[i];
        if !meta.superseded() {
            continue;
        }
        let by = meta.text("superseded_by");
        let Some(&bi) = by_title.get(by) else {
            continue;
        };
        if by == title {
            continue;
        }
        let (_, by_rel, _, by_body) = &pages[bi];
        history.push(format!("{rel}: {by_rel}가 대신합니다"));
        if !links(by_body).contains(title) {
            missing.push(format!("{by_rel}: 대체한 페이지 [[{title}]]을 본문에서 가리키지 않습니다. 무엇이 바뀌었는지 경위를 적으며 [[{title}]]으로 이으세요"));
        }
    }
    missing.sort();
    Ok((history, missing))
}

pub fn co_trigger(st: &dyn Store, root: &Path, max_bytes: i128) -> R<Vec<String>> {
    let mut sizes: BTreeMap<String, i128> = BTreeMap::new();
    for rel in norm_files(st, root) {
        let path = root.join(&rel);
        let Some((meta, _)) = load(st, &path)? else {
            continue;
        };
        let title = page_stem(st, &rel);
        if meta.superseded() || pystr::len(&title) < MIN_NORM_TITLE {
            continue;
        }
        // load가 같은 파일을 UTF-8로 읽었다
        let bytes = st.original(&path).map_err(io_err)?;
        let text = String::from_utf8_lossy(&bytes);
        let text = text.trim_matches(char::is_whitespace);
        sizes.insert(
            title,
            format!("## {}\n\n{text}\n\n", name_of(&rel)).len() as i128,
        );
    }
    let mut found = Vec::new();
    for title in sizes.keys() {
        let lowered = go_lower(title);
        let inside: Vec<&String> = sizes
            .keys()
            .filter(|o| *o != title && lowered.contains(&go_lower(o)))
            .collect();
        for other in &inside {
            found.push(format!("norms/{title}.md: 제목에 규범 「{other}」의 제목이 들어 있어 이 규범이 들어가는 일감에는 norms/{other}.md도 함께 들어갑니다"));
        }
        let total = sizes[title] + inside.iter().map(|o| sizes[*o]).sum::<i128>();
        if !inside.is_empty() && 0 < max_bytes && max_bytes < total {
            let together: Vec<String> = inside.iter().map(|o| format!("norms/{o}.md")).collect();
            found.push(format!("norms/{title}.md: 이 규범이 들어가는 일감에 함께 들어가는 규범({})과 합이 {total}바이트입니다 (예산 {max_bytes}바이트). software-factory가 이름순으로 담다가 넘는 규범을 지시에서 뺍니다", together.join(", ")));
        }
    }
    Ok(found)
}

pub fn norm_effect(
    st: &dyn Store,
    root: &Path,
    text: &str,
    name: &str,
) -> R<(Vec<String>, Vec<String>)> {
    let runs = match read_effect(text, name) {
        Ok(r) => r,
        Err(problems) => return Ok((Vec::new(), problems)),
    };
    let mut report = Vec::new();
    for rel in norm_files(st, root) {
        let Some(found) = runs.get(&nfc(name_of(&rel))) else {
            continue;
        };
        let Some((meta, _)) = load(st, &root.join(&rel))? else {
            continue;
        };
        let rel = nfc(&rel);
        let (used, dropped) = (&found[0], &found[1]);
        let approved = format!("(승인 {})", meta.text("approved_on"));
        if used.len() < MIN_EFFECT_RUNS || dropped.len() < MIN_EFFECT_RUNS {
            report.push(format!("{rel}: 판단 불가 (들어간 실행 {}건, 빠진 실행 {}건. 각 {MIN_EFFECT_RUNS}건 이상일 때만 비교합니다) {approved}", used.len(), dropped.len()));
        } else {
            report.push(format!(
                "{rel}: 들어간 실행 {}, 빠진 실행 {} {approved}",
                effect_summary(used),
                effect_summary(dropped)
            ));
        }
    }
    Ok((report, Vec::new()))
}

// ---------------------------------------------------------------- 구조 검사

/// 파이썬 dict 대입. 이미 있는 키는 자리를 지키고 값만 바뀐다(이름이 조합형과 풀린 꼴로 둘 있는 폴더).
fn upsert<T>(items: &mut Vec<(String, T)>, key: &str, value: T) {
    match items.iter_mut().find(|(k, _)| k == key) {
        Some(slot) => slot.1 = value,
        None => items.push((key.to_string(), value)),
    }
}

pub fn check(st: &dyn Store, root: &Path) -> R<Vec<String>> {
    let mut problems: Vec<String> = Vec::new();
    let mut pages: BTreeMap<String, String> = BTreeMap::new(); // 제목 -> 경로
    let mut bodies: Vec<(String, String)> = Vec::new(); // 경로 -> 본문
    let mut cited: Vec<(String, Vec<String>)> = Vec::new(); // 경로 -> 근거로 적은 경로
    let mut replaced: BTreeMap<String, String> = BTreeMap::new(); // 대체된 페이지의 제목 -> 대신하는 제목

    let (retired, unread) = read_retired(st, root)?;
    problems.extend(unread);
    let retired_map: HashMap<&str, &str> = retired
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();

    let manifest = read_manifest(st, root)?;
    let on_disk: HashSet<String> = raw_files(st, root).into_iter().collect();
    // 근거와 링크는 조합형으로 견준다
    let mut present: HashSet<String> = on_disk.iter().map(|n| nfc(n)).collect();
    let (new, bad) = unregistered(st, root)?;
    for name in &new {
        problems.push(format!(
            "{name}: 원본 목록({MANIFEST})에 없습니다. `tools/lint.py --add-raw`로 등록하세요"
        ));
    }
    problems.extend(bad.iter().map(|n| misnamed(n)));
    for (name, digest) in &manifest {
        if !on_disk.contains(name) {
            problems.push(format!(
                "{name}: 원본 목록에 있는데 파일이 없습니다. 원본은 지우지 않습니다"
            ));
        } else if sha256(st, &root.join(name))? != *digest {
            problems.push(format!(
                "{name}: 등록한 뒤에 내용이 바뀌었습니다. 원본은 고치지 않습니다"
            ));
        }
    }

    for kind in PAGE_DIRS {
        let folder = root.join(kind);
        if !st.is_dir(&folder) {
            continue;
        }
        // 바로 아래 파일만 페이지다. norms/runs/에는 software-factory의 실행 기록이 쌓인다.
        let mut all = Vec::new();
        walk(st, root, kind, &mut all);
        all.retain(|(parts, _)| parts.last().is_some_and(|n| n.ends_with(".md")));
        all.sort_by(|a, b| a.0.cmp(&b.0));
        for (parts, _) in &all {
            let rel = parts.join("/");
            if parts.len() != 2 && !rel.starts_with(RUNS) {
                problems.push(format!("{rel}: 하위 폴더의 글은 검사도 받지 않고 목차에서도 닿지 않습니다. {kind}/ 바로 아래에 두세요"));
            }
        }
        for rel0 in page_files_with_index(st, root, kind) {
            let rel = nfc(&rel0);
            if rel == INDEX {
                continue;
            }
            present.insert(rel.clone());
            let stem_ = page_stem(st, &rel0);
            let raw_stem = stem(name_of(&rel0));
            if nfc(raw_stem) != raw_stem {
                problems.push(format!("{rel}: {DECOMPOSED}"));
            }
            let (meta, body) = match read_page_raw(st, &root.join(&rel0)) {
                Ok(p) => p,
                Err(ReadErr::Front(e)) => {
                    problems.push(format!("{rel}: {e}"));
                    continue;
                }
                Err(ReadErr::Decode(f) | ReadErr::Io(f)) => return Err(f),
            };
            upsert(&mut bodies, &rel, body.clone());
            for key in required(kind) {
                if !meta.has(key) {
                    problems.push(format!("{rel}: frontmatter에 {key}가 없습니다"));
                }
            }
            for key in meta.0.keys() {
                if !required(kind).contains(&key.as_str()) && !OPTIONAL.contains(&key.as_str()) {
                    problems.push(format!("{rel}: frontmatter의 {key}는 모르는 항목입니다"));
                }
            }
            let mut date_keys: Vec<&str> =
                DATE_KEYS.iter().copied().filter(|k| meta.has(k)).collect();
            date_keys.sort_unstable();
            for key in date_keys {
                let v = meta.text(key);
                if !is_date_shape(v) {
                    problems.push(format!("{rel}: {key}는 YYYY-MM-DD여야 합니다: {}", repr(v)));
                } else if !on_calendar(v) {
                    problems.push(format!(
                        "{rel}: {key}가 달력에 없는 날짜입니다: {}",
                        repr(v)
                    ));
                }
            }
            if meta.has("approved_by") && meta.text("approved_by").is_empty() {
                problems.push(format!("{rel}: approved_by가 비어 있습니다"));
            }
            let title = meta.text("title").to_string();
            if title != stem_ {
                problems.push(format!(
                    "{rel}: title({})이 파일 이름({})과 다릅니다",
                    repr(&title),
                    repr(&stem_)
                ));
            } else if let Some(other) = pages.get(&title) {
                problems.push(format!("{rel}: 제목이 {other}와 겹칩니다"));
            } else {
                pages.insert(title.clone(), rel.clone());
                if meta.superseded() {
                    replaced.insert(title.clone(), meta.text("superseded_by").to_string());
                } else if kind == "norms" && pystr::len(&title) < MIN_NORM_TITLE {
                    problems.push(format!("{rel}: 제목이 {MIN_NORM_TITLE}글자보다 짧아 software-factory가 어느 일감의 지시에도 넣지 않습니다. 일감 글에 나올 낱말로 바꾸세요"));
                } else if kind == "norms"
                    && TASK_HEADINGS
                        .iter()
                        .any(|h| h.contains(&title.to_lowercase()))
                {
                    problems.push(format!("{rel}: 제목 {}은 일감마다 있는 절 제목에 들어 있어 software-factory가 모든 일감의 지시에 넣습니다. 이 규범이 필요한 일감에만 나올 낱말로 바꾸세요", repr(&title)));
                }
            }
            let sources: Vec<String> = meta.list("sources").to_vec();
            upsert(&mut cited, &rel, sources.clone());
            if meta.has("sources") && sources.is_empty() {
                problems.push(format!(
                    "{rel}: sources가 비어 있습니다. 근거 없는 페이지는 두지 않습니다"
                ));
            }
            for src in &sources {
                if !source_prefix(kind).iter().any(|p| src.starts_with(p)) {
                    problems.push(format!(
                        "{rel}: 근거 {src}는 {} 아래여야 합니다",
                        source_prefix(kind).join(" 또는 ")
                    ));
                } else if !present.contains(src) && !st.is_file(&root.join(src)) {
                    problems.push(format!("{rel}: 근거 {src}가 없습니다"));
                }
                // 원본 이름의 날짜는 원본이 들어온 날이라 그 원본을 요약한 페이지는 그 전에 고쳐졌을 수 없다
                let updated = meta.text("updated");
                if let Some(came) = raw_name_date(src) {
                    if is_date_shape(updated) && on_calendar(updated) && updated < came.as_str() {
                        problems.push(format!("{rel}: updated({updated})가 근거 {src}의 날짜({came})보다 이릅니다. 근거를 더한 날로 updated를 고치세요"));
                    }
                }
            }
            // 본문이 적은 원본이 sources에 없으면 --uncited, --weak-norms, --compression이 그 근거를 세지 못한다
            for src in raw_mentions(&body) {
                if !sources.contains(&src) {
                    problems.push(format!("{rel}: 본문이 적은 원본 {src}가 sources에 없습니다. sources에 더하거나 본문에서 빼세요. 이름 규칙 예시라면 펜스 코드 블록(```)에 두세요"));
                }
            }
            // 링크의 대상 이름은 옛 기록 페이지의 제목일 수 있으므로 빼고 본다
            let text = LINK
                .replace_all(&format!("{title}\n{body}"), "")
                .into_owned();
            let declared = meta.list("old_terms");
            for term in declared {
                if !retired_map.contains_key(term.as_str()) {
                    problems.push(format!(
                        "{rel}: old_terms의 {}은 퇴역 용어 목록({RETIRED})에 없습니다",
                        repr(term)
                    ));
                } else if !uses(&text, term) {
                    problems.push(format!(
                        "{rel}: old_terms의 {}을 이 페이지가 쓰지 않습니다. old_terms에서 지우세요",
                        repr(term)
                    ));
                }
            }
            for (term, now) in &retired {
                if !declared.contains(term) && uses(&text, term) {
                    problems.push(format!("{rel}: 퇴역한 용어 {}을 씁니다. 지금 용어는 {}입니다. 옛 기록이라 그대로 두는 페이지면 frontmatter의 old_terms에 적으세요", repr(term), repr(now)));
                }
            }
            let lines = strip(&body).matches('\n').count() + 1;
            if lines > max_lines(kind) {
                problems.push(format!(
                    "{rel}: 본문이 {lines}줄입니다 (상한 {}줄). 나누거나 줄이세요",
                    max_lines(kind)
                ));
            }
            if kind == "norms" && !meta.superseded() {
                let size = st.original(&root.join(&rel0)).map_err(io_err)?.len() as u64;
                if size > MAX_NORM_BYTES {
                    problems.push(format!("{rel}: 파일이 {size}바이트입니다 (상한 {MAX_NORM_BYTES}바이트). software-factory의 문맥 상한(max_bytes)을 넘겨 지시에서 빠질 수 있습니다. 나누거나 줄이세요"));
                }
            }
        }
    }

    for (title, by) in &replaced {
        if by == title || !pages.contains_key(by) {
            problems.push(format!(
                "{}: superseded_by({})에 해당하는 다른 페이지가 없습니다",
                pages[title],
                repr(by)
            ));
        } else if replaced.contains_key(by) {
            problems.push(format!("{}: superseded_by가 가리키는 [[{by}]]도 대체된 페이지입니다. 지금 유효한 페이지를 적으세요", pages[title]));
        }
    }

    let by_path: HashMap<&str, &str> = pages
        .iter()
        .map(|(t, r)| (r.as_str(), t.as_str()))
        .collect();
    // rel의 페이지가 name을 링크나 근거로 가리키면 낡은 내용이 계속 읽히는지
    let stale = |name: Option<&str>, rel: &str| -> bool {
        let me = by_path.get(rel).copied();
        match name {
            Some(n) => {
                replaced.contains_key(n)
                    && me.is_none_or(|m| !replaced.contains_key(m))
                    && Some(replaced[n].as_str()) != me
            }
            None => false,
        }
    };

    for (rel, body) in &bodies {
        for name in links(body) {
            if !pages.contains_key(&name) {
                problems.push(format!("{rel}: [[{name}]]에 해당하는 페이지가 없습니다"));
            } else if stale(Some(&name), rel) {
                problems.push(format!(
                    "{rel}: [[{name}]]은 대체된 페이지입니다. [[{}]]을 가리키세요",
                    replaced[&name]
                ));
            }
        }
    }
    // 규범은 wiki/ 페이지를 근거로 적을 수 있다. 원본(raw/)은 페이지가 아니라 by_path에 없다
    for (rel, sources) in &cited {
        for src in sources {
            let name = by_path.get(src.as_str()).copied();
            if stale(name, rel) {
                problems.push(format!(
                    "{rel}: 근거 {src}는 대체된 페이지입니다. [[{}]]을 근거로 삼으세요",
                    replaced[name.unwrap_or("")]
                ));
            }
        }
    }

    for rel in RULE_DOCS {
        if st.is_file(&root.join(rel)) {
            problems.extend(retired_in(rel, &read_text(st, &root.join(rel))?, &retired));
        }
    }

    let index = root.join(INDEX);
    if !st.is_file(&index) {
        problems.push(format!("{INDEX}: 없습니다"));
    } else {
        let index_text = nfc(&read_text(st, &index)?);
        problems.extend(retired_in(INDEX, &index_text, &retired));
        let listed = links(&index_text);
        for name in &listed {
            if !pages.contains_key(name) {
                problems.push(format!("{INDEX}: [[{name}]]에 해당하는 페이지가 없습니다"));
            }
        }
        let listed_set: HashSet<&String> = listed.iter().collect();
        for (title, rel) in &pages {
            if !listed_set.contains(title) {
                problems.push(format!("{INDEX}: {rel}가 목차에 없습니다"));
            }
        }
    }
    Ok(problems)
}

/// check는 목차를 건너뛰는 일을 직접 하므로 목차도 포함한 `d/` 바로 아래 페이지 경로를 준다.
fn page_files_with_index(st: &dyn Store, root: &Path, d: &str) -> Vec<String> {
    glob_md(st, root, d)
        .into_iter()
        .map(|n| format!("{d}/{n}"))
        .collect()
}
