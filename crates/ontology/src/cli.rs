//! 명령줄 하나를 돌려 표준 출력, 표준 오류, 종료 코드를 정한다. Go `main.go`의 `run`과 `cli`를 옮겼다.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;

use crate::count::{percent, shares, spread, Counted, Tally};
use crate::flags::{self, Diag, Flags, ParseError};
use crate::gofmt::{csv_record, csv_text, format_float_f, one_line, path_error, quote};
use crate::json::{
    self, ActionJson, DerivedJson, LinkJson, ObjectJson, QueryJson, StatJson, TalliesJson,
    TallyJson, TypeJson, VersionJson,
};
use crate::schema::{self, Action, Object, Query, Schema};
use crate::store::{Instance, Store};
use crate::timeutil::Clock;

/// 사용법 글. 줄바꿈으로 끝나지 않는다.
pub const USAGE: &str = include_str!("usage.txt");

/// `-json` 출력 모양의 판 번호다. 키를 더하기만 하면 그대로 두고, 키를 빼거나 이름, 형, 뜻을 바꾸면 올린다.
pub const JSON_CONTRACT: i64 = 1;

/// 빌드 판. Go는 빌드 정보의 모듈 판을 쓰지만 Rust는 크레이트 판을 쓴다.
pub const BUILD_VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));

/// 명령이 끝난 모양. 결과 있음(`-fail`)은 오류가 아니라 종료 코드 3이다.
#[derive(Debug, PartialEq, Eq)]
pub enum Fail {
    Found,
    Msg(String),
}

impl From<String> for Fail {
    fn from(s: String) -> Fail {
        Fail::Msg(s)
    }
}

type Res = Result<(), Fail>;

/// 지금과 이 기계의 시간대. 조건의 상대 시각과 날짜 가르기의 기준이다.
pub struct Env {
    pub clock: Clock,
    pub now: Timestamp,
}

/// 표준 출력과 표준 오류에 쓸 글자를 모은다. `json`이 참이면 사용법과 옵션 오류 줄은 버린다.
#[derive(Default)]
pub struct Io {
    pub out: String,
    pub err: String,
    pub json: bool,
}

impl Diag for Io {
    fn write_line(&mut self, text: &str) {
        if !self.json {
            self.err.push_str(text);
            self.err.push('\n');
        }
    }

    fn set_json(&mut self, on: bool) {
        self.json = on;
    }
}

impl Io {
    fn line(&mut self, text: &str) {
        self.out.push_str(text);
        self.out.push('\n');
    }
}

/// 한 줄 오류 두 개를 `errors.Join`처럼 줄바꿈으로 잇는다.
fn join_errs(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(a), Some(b)) => Some(format!("{a}\n{b}")),
        (a, None) => a,
        (None, b) => b,
    }
}

/// 저널 하나. `project`는 `-C`로 찾았을 때의 폴더 이름이다.
#[derive(Clone)]
struct Journal {
    project: String,
    path: String,
}

/// Go `filepath.Clean`처럼 경로를 정리한다.
fn clean_path(p: &str) -> String {
    if p.is_empty() {
        return ".".to_string();
    }
    let rooted = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let joined = parts.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_string(),
        (false, false) => joined,
    }
}

fn journals(db_path: &str, all: &str) -> Result<Vec<Journal>, String> {
    if !db_path.is_empty() && !all.is_empty() {
        return Err("-d와 -C는 함께 쓸 수 없습니다".to_string());
    }
    if !db_path.is_empty() {
        return Ok(vec![Journal {
            project: String::new(),
            path: db_path.to_string(),
        }]);
    }
    if all.is_empty() {
        return Err("-d로 저널 파일을, 또는 -C로 프로젝트들의 폴더를 알려 주세요".to_string());
    }
    // <폴더>/*/.factory/journal.db. 이름순이다
    let mut names: Vec<String> = match std::fs::read_dir(all) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(_) => Vec::new(),
    };
    names.sort();
    let mut out = Vec::new();
    for name in names {
        let factory: PathBuf = Path::new(all).join(&name).join(".factory");
        if !factory.is_dir() {
            continue;
        }
        let has = std::fs::read_dir(&factory)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .any(|e| e.file_name() == "journal.db")
            })
            .unwrap_or(false);
        if has {
            out.push(Journal {
                project: name.clone(),
                path: clean_path(&format!("{all}/{name}/.factory/journal.db")),
            });
        }
    }
    if out.is_empty() {
        return Err(format!(
            "{all} 아래에 .factory/journal.db가 든 폴더가 없습니다"
        ));
    }
    Ok(out)
}

/// 저널 하나를 열어 `f`를 돌리고 닫는다.
fn each<T>(
    j: &Journal,
    schema: &Schema,
    env: &Env,
    f: impl FnOnce(&Store) -> Result<T, String>,
) -> Result<T, String> {
    let store = Store::open(&j.path, schema, &env.clock, env.now)?;
    f(&store)
}

/// 표를 찍는 방식. 탭 표나 CSV다.
struct Sheet<'a> {
    csv: bool,
    object: &'a Object,
}

impl Sheet<'_> {
    /// 열 `names`의 `values`. CSV에서는 글자 칸(시각 속성, 숫자 속성, 파생 속성이 아닌 칸)을 `csv_text`로 바꾼다.
    fn cells(&self, names: &[String], values: &[String]) -> Vec<String> {
        if !self.csv {
            return values.to_vec();
        }
        let numeric = self.object.numeric();
        csv_text(values, |i| {
            names
                .get(i)
                .is_some_and(|n| !self.object.times.contains(n) && !numeric.contains(n))
        })
    }

    /// 줄 앞에 붙는 프로젝트 칸이다. 폴더 이름이라 글자 칸이다.
    fn lead(&self, j: &Journal) -> Vec<String> {
        if j.project.is_empty() {
            return Vec::new();
        }
        if self.csv {
            return csv_text(std::slice::from_ref(&j.project), |_| true);
        }
        vec![j.project.clone()]
    }

    /// 표 한 줄을 쓴다. 탭 표는 raw를 그대로, cells만 한 줄로 줄여 쓴다.
    fn row(&self, io: &mut Io, raw: &[String], cells: &[String]) {
        if self.csv {
            let all: Vec<String> = raw.iter().chain(cells.iter()).cloned().collect();
            io.out.push_str(&csv_record(&all));
            return;
        }
        let all: Vec<String> = raw
            .iter()
            .cloned()
            .chain(cells.iter().map(|c| one_line(c)))
            .collect();
        io.line(&all.join("\t"));
    }
}

/// 명령 하나를 돌리고 결과를 `io.out`에, 사용법과 옵션 오류 줄을 `io.err`에 쓴다. 오류로 끝나도 그때까지 쓴 것은 남는다.
pub fn run(args: &[String], io: &mut Io, env: &Env) -> Res {
    // Go의 BoolVar가 정의할 때 값을 기본값으로 되돌린다
    io.json = false;
    let flags = match flags::parse(args, flags::DEFS, USAGE, io) {
        Ok(f) => f,
        Err(e @ (ParseError::Help | ParseError::Msg(_))) => return Err(Fail::Msg(e.text())),
    };
    if flags.arg(0) == "version" {
        return run_version(&flags, io);
    }
    // 빈 -ratio는 주지 않은 것과 구별한다. 셸 변수가 빈 채로 넘어가면 비율 없는 count가 성공으로 끝나기 때문이다
    if flags.is_set("ratio") && flags.string("ratio").trim().is_empty() {
        return Err("-ratio에 조건을 적습니다 (예: -ratio 'reverted_at!=')"
            .to_string()
            .into());
    }
    let schema_path = if flags.is_set("s") {
        flags.string("s")
    } else {
        "schema.yaml"
    };
    let schema = schema::load(schema_path, &env.clock, env.now)?;
    let cmd = flags.arg(0);
    let head = &args[..args.len() - flags.narg()];
    if cmd == "q" {
        return run_query(
            &schema,
            head,
            &flags.args[1..],
            flags.boolean("json"),
            io,
            env,
        );
    }
    if cmd == "act" {
        return run_act(&schema, &flags, io, env);
    }
    if cmd == "report" {
        let others: Vec<String> = flags
            .visited()
            .filter(|n| *n != "s" && *n != "C")
            .map(|n| format!("-{n}"))
            .collect();
        if flags.string("C").is_empty() {
            return Err("report는 -C로 씁니다".to_string().into());
        }
        if !others.is_empty() {
            return Err(format!("report에는 -s와 -C만 씁니다 ({})", others.join(", ")).into());
        }
        if flags.narg() > 1 {
            return Err(
                "report는 인자를 받지 않습니다. 매개변수를 바꾸려면 q <이름> since=8w처럼 씁니다"
                    .to_string()
                    .into(),
            );
        }
        return run_report(&schema, head, io, env);
    }
    let as_json = flags.boolean("json");
    let (sum, wide, share, delta) = (
        flags.boolean("sum"),
        flags.boolean("wide"),
        flags.boolean("share"),
        flags.boolean("delta"),
    );
    let (all, db_path) = (flags.string("C"), flags.string("d"));
    let (stat, ratio) = (flags.string("stat"), flags.string("ratio"));
    let as_csv = flags.boolean("csv");
    let fail = flags.boolean("fail");
    let cols_have_comma = flags.arg(2).contains(',');
    if as_json && !["list", "show", "count", "types"].contains(&cmd) {
        return Err(
            "-json은 list, show, count, types와 이름 없는 q, act에만 씁니다"
                .to_string()
                .into(),
        );
    }
    if sum && (all.is_empty() || cmd != "count") {
        return Err("-sum은 -C의 count에만 씁니다".to_string().into());
    }
    if wide && (cmd != "count" || as_json || !cols_have_comma) {
        return Err(
            "-wide는 열을 둘 이상 준 count의 표에만 씁니다 (-json과 함께 쓰지 않습니다)"
                .to_string()
                .into(),
        );
    }
    if share && (cmd != "count" || as_json || wide || !cols_have_comma) {
        return Err(
            "-share는 열을 둘 이상 준 count의 표에만 씁니다 (-json, -wide와 함께 쓰지 않습니다)"
                .to_string()
                .into(),
        );
    }
    if !stat.is_empty() && (cmd != "count" || wide || share) {
        return Err(
            "-stat은 count에만 씁니다 (-wide, -share와 함께 쓰지 않습니다)"
                .to_string()
                .into(),
        );
    }
    if !ratio.is_empty() && (cmd != "count" || as_json || wide || share || !stat.is_empty()) {
        return Err(
            "-ratio는 count의 표에만 씁니다 (-json, -wide, -share, -stat과 함께 쓰지 않습니다)"
                .to_string()
                .into(),
        );
    }
    if delta
        && (cmd != "count"
            || !flags.arg(2).contains(':')
            || as_json
            || wide
            || share
            || !stat.is_empty()
            || !ratio.is_empty())
    {
        return Err(
            "-delta는 날, 주, 달로 묶은 열이 있는 count의 표에만 씁니다 (-json, -wide, -share, -stat, -ratio와 함께 쓰지 않습니다)"
                .to_string()
                .into(),
        );
    }
    if as_csv && (as_json || (cmd != "list" && cmd != "count")) {
        return Err(
            "-csv는 list와 count에만 씁니다 (-json과 함께 쓰지 않습니다)"
                .to_string()
                .into(),
        );
    }
    if fail && cmd != "list" && cmd != "count" {
        return Err("-fail은 list와 count에만 씁니다".to_string().into());
    }
    if flags.narg() == 1 && cmd == "types" {
        if as_json {
            io.out.push_str(&json::pretty(&types_json(&schema)));
        } else {
            print_types(&schema, io);
        }
        return Ok(());
    }
    let targets = match journals(db_path, all) {
        Ok(t) => t,
        Err(e) => {
            io.write_line(USAGE);
            return Err(e.into());
        }
    };
    let default_object = Object::default();
    let o = schema.objects.get(flags.arg(1)).unwrap_or(&default_object);
    let sheet = Sheet {
        csv: as_csv,
        object: o,
    };
    let prefix = |j: &Journal| {
        if j.project.is_empty() {
            String::new()
        } else {
            format!("{}\t", j.project)
        }
    };
    if flags.narg() == 1 && cmd == "check" {
        let mut failed: Option<String> = None;
        for j in &targets {
            let mut notices: Vec<String> = Vec::new();
            let r = each(j, &schema, env, |store| {
                let problems = store.check().err();
                let found = store.notices();
                let err = match found {
                    Ok(n) => {
                        notices = n;
                        None
                    }
                    Err(e) => Some(e),
                };
                match join_errs(problems, err) {
                    Some(e) => Err(e),
                    None => Ok(()),
                }
            });
            // 알림은 종료 코드를 바꾸지 않는다. 오류가 있어도 먼저 찍는다
            for n in &notices {
                io.line(&format!("{}알림: {n}", prefix(j)));
            }
            match r {
                Err(e) => failed = join_errs(failed, Some(format!("{}: {e}", j.path))),
                Ok(()) => io.line(&format!("{}스키마와 저널이 맞습니다", prefix(j))),
            }
        }
        return match failed {
            Some(e) => Err(e.into()),
            None => Ok(()),
        };
    }
    if flags.narg() >= 2 && cmd == "list" {
        return cmd_list(
            &schema,
            &flags,
            &targets,
            &sheet,
            as_json,
            fail,
            !all.is_empty(),
            io,
            env,
        );
    }
    if flags.narg() >= 3 && cmd == "count" {
        let opts = CountOpts {
            as_json,
            sum,
            wide,
            share,
            delta,
            fail,
            stat: stat.to_string(),
            ratio: ratio.to_string(),
            all: !all.is_empty(),
        };
        return cmd_count(&schema, &flags, &targets, &sheet, &opts, io, env);
    }
    if flags.narg() == 3 && cmd == "show" {
        if !all.is_empty() {
            return Err("show는 -d로 저널 하나를 정해서 씁니다".to_string().into());
        }
        let typ = flags.arg(1);
        let r = each(&targets[0], &schema, env, |store| {
            let (in_, related) = store.show(typ, flags.arg(2))?;
            if as_json {
                let row = object_json(&targets[0], o, &in_, Some(related));
                io.out.push_str(&json::pretty(&vec![row]));
                return Ok(());
            }
            io.line(&format!("{typ} {}", in_.key));
            for (i, p) in o.properties.iter().enumerate() {
                io.line(&format!("  {p}: {}", in_.values[i]));
            }
            for r in related {
                let arrow = if r.out { "-->" } else { "<--" };
                io.line(&format!(
                    "  {arrow} {} {}: {}",
                    r.link,
                    r.kind,
                    r.keys.join(", ")
                ));
            }
            Ok(())
        });
        return r.map_err(Fail::Msg);
    }
    io.write_line(USAGE);
    Err(format!("명령 {}를 모릅니다", quote(&flags.args.join(" "))).into())
}

fn found_or_nil(fail: bool, found: i64) -> Res {
    if fail && found > 0 {
        Err(Fail::Found)
    } else {
        Ok(())
    }
}

fn object_json(
    j: &Journal,
    o: &Object,
    in_: &Instance,
    links: Option<Vec<crate::store::Related>>,
) -> ObjectJson {
    let mut props = BTreeMap::new();
    for p in &o.properties {
        props.insert(p.clone(), in_.value(o, p));
    }
    ObjectJson {
        project: j.project.clone(),
        key: in_.key.clone(),
        properties: props,
        links,
    }
}

#[allow(clippy::too_many_arguments)]
fn cmd_list(
    schema: &Schema,
    flags: &Flags,
    targets: &[Journal],
    sheet: &Sheet,
    as_json: bool,
    fail: bool,
    has_all: bool,
    io: &mut Io,
    env: &Env,
) -> Res {
    let o = sheet.object;
    let mut header: Vec<String> = vec!["key".to_string()];
    header.extend(o.properties.iter().cloned());
    if has_all {
        header.insert(0, "project".to_string());
    }
    if !as_json {
        sheet.row(io, &header, &[]);
    }
    let mut rows: Vec<ObjectJson> = Vec::new();
    let mut found = 0;
    let typ = flags.arg(1);
    let conds = &flags.args[2..];
    for j in targets {
        let r = each(j, schema, env, |store| {
            let items = store.list(typ, conds)?;
            found += items.len() as i64;
            for in_ in &items {
                if as_json {
                    rows.push(object_json(j, o, in_, None));
                    continue;
                }
                let mut values = vec![in_.key.clone()];
                values.extend(in_.values.iter().cloned());
                let cols = o.columns();
                let cells = sheet.cells(&cols, &values);
                let mut raw = sheet.lead(j);
                raw.push(cells[0].clone());
                sheet.row(io, &raw, &cells[1..]);
            }
            Ok(())
        });
        if let Err(e) = r {
            return Err(format!("{}: {e}", j.path).into());
        }
    }
    if as_json {
        io.out.push_str(&json::pretty(&rows));
    }
    found_or_nil(fail, found)
}

struct CountOpts {
    as_json: bool,
    sum: bool,
    wide: bool,
    share: bool,
    delta: bool,
    fail: bool,
    stat: String,
    ratio: String,
    all: bool,
}

/// -stat을 준 count의 표에서 count 뒤에 붙는 네 칸이다. 값이 없는 묶음은 빈 칸이다.
fn stat_cells(t: &Tally) -> Vec<String> {
    match t.summary() {
        Some(s) => s.iter().map(|v| format_float_f(*v)).collect(),
        None => vec![String::new(); 4],
    }
}

/// -ratio를 준 count의 표에서 count 뒤에 붙는 두 칸, 곧 조건에도 맞는 수와 count에 대한 백분율이다.
fn ratio_cells(t: &Tally) -> Vec<String> {
    vec![t.matches.to_string(), percent(t.matches, t.count)]
}

fn stat_json(t: &Tally) -> StatJson {
    match t.summary() {
        Some(s) => StatJson {
            min: Some(s[0]),
            median: Some(s[1]),
            max: Some(s[2]),
            total: Some(s[3]),
        },
        None => StatJson::default(),
    }
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum CountRow {
    One(TallyJson),
    Many(TalliesJson),
}

fn cmd_count(
    schema: &Schema,
    flags: &Flags,
    targets: &[Journal],
    sheet: &Sheet,
    opts: &CountOpts,
    io: &mut Io,
    env: &Env,
) -> Res {
    let typ = flags.arg(1);
    let columns: Vec<String> = flags.arg(2).split(',').map(str::to_string).collect();
    // names는 열의 이름이다. started_at:week의 묶음 단위를 뗀다
    let names: Vec<String> = columns
        .iter()
        .map(|c| c.split(':').next().unwrap_or("").to_string())
        .collect();
    let head: Vec<String> = if opts.all && !opts.sum {
        vec!["project".to_string()]
    } else {
        Vec::new()
    };
    let spreads = opts.wide || opts.share;
    if !opts.as_json && !spreads {
        let mut line: Vec<String> = head.clone();
        line.extend(columns.iter().cloned());
        line.push("count".to_string());
        if !opts.stat.is_empty() {
            line.extend(["min", "median", "max", "total"].map(String::from));
        }
        if !opts.ratio.is_empty() {
            line.extend(["match", "ratio"].map(String::from));
        }
        if opts.delta {
            line.push("delta".to_string());
        }
        sheet.row(io, &line, &[]);
    }
    let mut rows: Vec<CountRow> = Vec::new();
    // 펼친 표는 칸이 될 값을 모든 저널에서 모은 뒤에 찍는다
    let mut spreading: Vec<(Journal, Vec<Tally>)> = Vec::new();
    let mut summed = Counted::default();
    let mut found = 0;
    let conds = &flags.args[3..];
    let empty_journal = Journal {
        project: String::new(),
        path: String::new(),
    };
    let mut emit = |io: &mut Io, j: &Journal, counted: &Counted, rows: &mut Vec<CountRow>| {
        if spreads {
            spreading.push((j.clone(), counted.ordered()));
            return;
        }
        let tallies = counted.ordered();
        let deltas = counted.deltas(&tallies);
        for (i, t) in tallies.iter().enumerate() {
            if !opts.as_json {
                let mut line = sheet.cells(&names, &t.values);
                line.push(t.count.to_string());
                if !opts.stat.is_empty() {
                    line.extend(stat_cells(t));
                }
                if !opts.ratio.is_empty() {
                    line.extend(ratio_cells(t));
                }
                if opts.delta {
                    line.push(deltas[i].clone());
                }
                sheet.row(io, &sheet.lead(j), &line);
                continue;
            }
            let stat = (!opts.stat.is_empty()).then(|| stat_json(t));
            if t.values.len() == 1 {
                rows.push(CountRow::One(TallyJson {
                    project: j.project.clone(),
                    value: t.values[0].clone(),
                    count: t.count,
                    stat,
                }));
            } else {
                rows.push(CountRow::Many(TalliesJson {
                    project: j.project.clone(),
                    values: t.values.clone(),
                    count: t.count,
                    stat,
                }));
            }
        }
    };
    for j in targets {
        let r = each(j, schema, env, |store| {
            let counted = if opts.ratio.is_empty() {
                store.measure(typ, flags.arg(2), &opts.stat, conds)?
            } else {
                store.ratio(typ, flags.arg(2), &opts.ratio, conds)?
            };
            // -ratio와 함께면 결과는 분자(match)다. 분모만 있는 줄은 "있음"이 아니다
            for t in &counted.tallies {
                found += if opts.ratio.is_empty() {
                    t.count
                } else {
                    t.matches
                };
            }
            Ok(counted)
        });
        match r {
            Err(e) => return Err(format!("{}: {e}", j.path).into()),
            Ok(counted) => {
                if opts.sum {
                    summed.add(counted);
                } else {
                    emit(io, j, &counted, &mut rows);
                }
            }
        }
    }
    // 합친 수는 모든 저널을 읽은 뒤에 낸다. 중간에 오류가 나면 일부만 더한 수를 내지 않는다
    if opts.sum {
        emit(io, &empty_journal, &summed, &mut rows);
    }
    if opts.as_json {
        io.out.push_str(&json::pretty(&rows));
        return found_or_nil(opts.fail, found);
    }
    if spreads {
        let last = columns.len() - 1;
        let mut heads: Vec<String> = Vec::new();
        for (_, tallies) in &spreading {
            for t in tallies {
                heads.push(t.values[last].clone());
            }
        }
        heads.sort();
        heads.dedup();
        let total: Vec<String> = if opts.share {
            vec!["total".to_string()]
        } else {
            Vec::new()
        };
        let mut raw = head.clone();
        raw.extend(columns[..last].iter().cloned());
        raw.extend(total);
        let head_names = vec![names[last].clone(); heads.len()];
        sheet.row(io, &raw, &sheet.cells(&head_names, &heads));
        for (j, tallies) in &spreading {
            let lines = if opts.share {
                shares(tallies, &heads)
            } else {
                spread(tallies, &heads)
            };
            for line in lines {
                let mut cells = sheet.cells(&names[..last], &line[..last]);
                cells.extend(line[last..].iter().cloned());
                sheet.row(io, &sheet.lead(j), &cells);
            }
        }
    }
    found_or_nil(opts.fail, found)
}

fn print_types(schema: &Schema, io: &mut Io) {
    for typ in schema.types() {
        let o = &schema.objects[&typ];
        io.line(&format!(
            "{typ}\t{}.{}\t{}",
            o.table,
            o.key,
            o.properties.join(", ")
        ));
        for c in o.fields() {
            if let Some(text) = o.descriptions.get(&c) {
                io.line(&format!("  {c}: {text}"));
            }
        }
        for (name, conds) in &o.segments {
            io.line(&format!("  @{name}: {}", conds.join(" ")));
        }
    }
    for l in &schema.links {
        io.line(&format!("{} --{}--> {}", l.from, l.name, l.to));
    }
    // 파생 속성은 링크로 정의하므로 링크 뒤에 적는다
    for typ in schema.types() {
        let o = &schema.objects[&typ];
        for d in &o.derived {
            let mut of = d.of.clone();
            if !d.property.is_empty() {
                of.push('.');
                of.push_str(&d.property);
            }
            let mut line = format!("{typ}.{} = {}({of})", d.name, d.agg);
            if !d.where_.is_empty() {
                line.push_str(" where ");
                line.push_str(&d.where_.join(" "));
            }
            io.line(&line);
        }
        for (name, expr) in &o.durations {
            io.line(&format!("{typ}.{name} = {expr}"));
        }
    }
}

fn types_json(schema: &Schema) -> Vec<TypeJson> {
    schema
        .types()
        .into_iter()
        .map(|typ| {
            let o = &schema.objects[&typ];
            TypeJson {
                kind: typ.clone(),
                table: o.table.clone(),
                key: o.key.clone(),
                properties: o.properties.clone(),
                times: o.times.clone(),
                numbers: o.numbers.clone(),
                descriptions: o.descriptions.clone(),
                segments: o.segments.clone(),
                derived: o
                    .derived
                    .iter()
                    .map(|d| DerivedJson {
                        name: d.name.clone(),
                        of: d.of.clone(),
                        agg: d.agg.clone(),
                        property: d.property.clone(),
                        where_: d.where_.clone(),
                    })
                    .collect(),
                durations: o.durations.clone(),
                links: schema
                    .links
                    .iter()
                    .filter(|l| l.from == typ)
                    .map(|l| LinkJson {
                        name: l.name.clone(),
                        column: l.column.clone(),
                        to: l.to.clone(),
                    })
                    .collect(),
            }
        })
        .collect()
}

/// 빌드 판과 JSON 계약의 판 번호를 낸다. 스키마와 저널을 읽지 않는다.
fn run_version(flags: &Flags, io: &mut Io) -> Res {
    let others: Vec<String> = flags
        .visited()
        .filter(|n| *n != "s" && *n != "json")
        .map(|n| format!("-{n}"))
        .collect();
    if !others.is_empty() {
        return Err(format!("version에는 -json만 씁니다 ({})", others.join(", ")).into());
    }
    if flags.narg() > 1 {
        return Err("version은 인자를 받지 않습니다".to_string().into());
    }
    if flags.boolean("json") {
        let v = VersionJson {
            version: BUILD_VERSION.to_string(),
            json_contract: JSON_CONTRACT,
        };
        io.out.push_str(&json::compact(&v));
        return Ok(());
    }
    io.line(&format!(
        "ontology {BUILD_VERSION} json_contract={JSON_CONTRACT}"
    ));
    Ok(())
}

/// 저장된 질의를 다룬다. 이름이 없으면 질의마다 이름, 설명, 인자를 한 줄로 찍는다.
/// 이름이 있으면 명령줄의 옵션 뒤에 매개변수를 바꾼 인자를 붙여 `run`을 다시 부른다.
fn run_query(
    schema: &Schema,
    flags: &[String],
    rest: &[String],
    as_json: bool,
    io: &mut Io,
    env: &Env,
) -> Res {
    if rest.is_empty() && as_json {
        let rows: Vec<QueryJson> = schema
            .queries
            .iter()
            .map(|q| QueryJson {
                name: q.name.clone(),
                description: q.description.clone(),
                params: q.params.clone(),
                args: q.args.clone(),
            })
            .collect();
        io.out.push_str(&json::pretty(&rows));
        return Ok(());
    }
    if rest.is_empty() {
        for q in &schema.queries {
            io.line(&format!(
                "{}\t{}\t{}",
                q.name,
                q.description,
                q.args.join(" ")
            ));
        }
        return Ok(());
    }
    let Some(q) = schema.queries.iter().find(|q| q.name == rest[0]) else {
        let names: Vec<&str> = schema.queries.iter().map(|q| q.name.as_str()).collect();
        return Err(format!(
            "저장된 질의 {}가 없습니다 ({})",
            quote(&rest[0]),
            names.join(", ")
        )
        .into());
    };
    let expanded = q.expand(&rest[1..])?;
    let mut all: Vec<String> = flags.to_vec();
    all.extend(expanded);
    run(&all, io, env)
}

/// 액션을 다룬다. 이름이 없으면 액션마다 이름, 종류, 설명, 조건, 명령 틀을 한 줄로 찍는다.
/// 이름이 있으면 그 액션의 조건과 덧붙인 조건에 모두 맞는 객체마다 key와 채운 명령 줄을 찍는다. 명령은 실행하지 않는다.
fn run_act(schema: &Schema, flags: &Flags, io: &mut Io, env: &Env) -> Res {
    let mut others: Vec<String> = Vec::new();
    let mut as_json = false;
    for n in flags.visited() {
        if n == "json" && flags.narg() == 1 {
            as_json = flags.boolean("json");
        } else if n != "s" && n != "d" && n != "C" {
            others.push(format!("-{n}"));
        }
    }
    if !others.is_empty() {
        return Err(format!(
            "act에는 -s, -d, -C만 씁니다. 이름 없는 act는 -json도 받습니다 ({})",
            others.join(", ")
        )
        .into());
    }
    if as_json {
        let rows: Vec<ActionJson> = schema
            .actions
            .iter()
            .map(|a| ActionJson {
                name: a.name.clone(),
                description: a.description.clone(),
                on: a.on.clone(),
                when: a.when.clone(),
                command: a.command.clone(),
                latest_per: a.latest_per.clone(),
            })
            .collect();
        io.out.push_str(&json::pretty(&rows));
        return Ok(());
    }
    if flags.narg() == 1 {
        for a in &schema.actions {
            io.line(&format!(
                "{}\t{}\t{}\t{}\t{}",
                a.name,
                a.on,
                a.description,
                a.when.join(" "),
                a.command
            ));
        }
        return Ok(());
    }
    let Some(a) = schema.actions.iter().find(|a| a.name == flags.arg(1)) else {
        let names: Vec<&str> = schema.actions.iter().map(|a| a.name.as_str()).collect();
        return Err(format!(
            "액션 {}가 없습니다 ({})",
            quote(flags.arg(1)),
            names.join(", ")
        )
        .into());
    };
    let (db_path, all) = (flags.string("d"), flags.string("C"));
    let targets = journals(db_path, all)?;
    let mut header = "key\tcommand".to_string();
    if !all.is_empty() {
        header = format!("project\t{header}");
    }
    io.line(&header);
    let default_object = Object::default();
    let o = schema.objects.get(&a.on).unwrap_or(&default_object);
    for j in &targets {
        let r = each(j, schema, env, |store| {
            let mut conds = a.when.clone();
            conds.extend(flags.args[2..].iter().cloned());
            let mut items = store.list(&a.on, &conds)?;
            if !a.latest_per.is_empty() {
                items = latest_only(store, &a.on, o, &a.latest_per, items)?;
            }
            for in_ in &items {
                let why = skipped(a, o, &j.project, in_);
                if !why.is_empty() {
                    let mut place = String::new();
                    if !j.project.is_empty() {
                        place = format!("프로젝트 {}, ", quote(&j.project));
                    }
                    io.err.push_str(&format!(
                        "알림: 액션 {}: {place}{} {}: {why} 건너뜁니다\n",
                        a.name,
                        a.on,
                        quote(&in_.key)
                    ));
                    continue;
                }
                let mut lead = String::new();
                if !j.project.is_empty() {
                    lead = format!("{}\t", j.project);
                }
                io.line(&format!(
                    "{lead}{}\t{}",
                    in_.key,
                    a.fill(o, |o, c| in_.value(o, c))
                ));
            }
            Ok(())
        });
        if let Err(e) = r {
            return Err(format!("{}: {e}", j.path).into());
        }
    }
    Ok(())
}

/// `items` 가운데 `per` 값이 같은 `kind` 객체들 중 key가 가장 큰 것만 남긴다.
/// key는 정수끼리는 수로, 글자끼리는 사전순으로 견주고 정수가 글자보다 앞이다. `per` 값이 빈 객체는 묶지 않고 각각 둔다.
fn latest_only(
    store: &Store,
    kind: &str,
    o: &Object,
    per: &str,
    items: Vec<Instance>,
) -> Result<Vec<Instance>, String> {
    let all = store.list(kind, &[])?;
    let later = |a: &str, b: &str| -> bool {
        match (a.parse::<i64>(), b.parse::<i64>()) {
            (Ok(x), Ok(y)) => x > y,
            (Ok(_), Err(_)) => false,
            (Err(_), Ok(_)) => true,
            _ => a > b,
        }
    };
    let mut latest: BTreeMap<String, String> = BTreeMap::new();
    for in_ in &all {
        let g = in_.value(o, per);
        if g.is_empty() {
            continue;
        }
        match latest.get(&g) {
            Some(k) if !later(&in_.key, k) => {}
            _ => {
                latest.insert(g, in_.key.clone());
            }
        }
    }
    Ok(items
        .into_iter()
        .filter(|in_| {
            let g = in_.value(o, per);
            g.is_empty() || latest.get(&g) == Some(&in_.key)
        })
        .collect())
}

/// act가 이 객체의 명령 줄을 내지 않는 까닭이다. 없으면 빈 글자다.
/// key, project, 채울 값에 제어 문자가 들면 표의 칸이 밀리거나 줄이 나뉜다. 채울 값이 `-`로 시작하면 명령이 옵션으로 읽는다.
fn skipped(a: &Action, o: &Object, project: &str, in_: &Instance) -> String {
    let control = |v: &str| v.chars().any(char::is_control);
    if control(project) {
        return "project에 제어 문자가 있어".to_string();
    }
    if control(&in_.key) {
        return "key에 제어 문자가 있어".to_string();
    }
    for (start, end, name) in schema::placeholders(&a.command) {
        let v = in_.value(o, name);
        let m = &a.command[start..end];
        if control(&v) {
            return format!("{m}의 값에 제어 문자가 있어");
        }
        if v.starts_with('-') {
            return format!("{m}의 값이 -로 시작해");
        }
    }
    String::new()
}

/// 저장된 질의마다 `# 이름: 설명` 줄을 찍고 기본 매개변수로 `q <이름>`처럼 돌린다. 질의 사이에 빈 줄 하나를 둔다.
/// 질의 하나가 오류로 끝나면 거기서 멈춘다. 그때까지 쓴 것은 남는다.
fn run_report(schema: &Schema, flags: &[String], io: &mut Io, env: &Env) -> Res {
    for (i, q) in schema.queries.iter().enumerate() {
        if i > 0 {
            io.line("");
        }
        io.line(&format!("# {}: {}", q.name, q.description));
        let r = match Query::expand(q, &[]) {
            Ok(expanded) => {
                let mut all: Vec<String> = flags.to_vec();
                all.extend(expanded);
                run(&all, io, env)
            }
            Err(e) => Err(Fail::Msg(e)),
        };
        if let Err(e) = r {
            return match e {
                Fail::Found => Err(Fail::Msg(format!(
                    "질의 {}: {}",
                    q.name, "결과가 있습니다 (-fail)"
                ))),
                Fail::Msg(m) => Err(Fail::Msg(format!("질의 {}: {m}", q.name))),
            };
        }
    }
    Ok(())
}

/// 종료 코드를 정한다. 성공은 0, 결과 있음 하나뿐이면 3, 그 밖의 오류는 1이다.
pub fn exit_code(r: &Res) -> i32 {
    match r {
        Ok(()) => 0,
        Err(Fail::Found) => 3,
        Err(Fail::Msg(_)) => 1,
    }
}

/// 명령 하나를 돌려 표준 출력으로 갈 글자, 표준 오류로 갈 글자, 종료 코드를 돌려준다.
pub fn cli(args: &[String], env: &Env) -> (String, String, i32) {
    let mut io = Io::default();
    let r = run(args, &mut io, env);
    let code = exit_code(&r);
    if let Err(Fail::Msg(m)) = &r {
        if io.json {
            let mut e = BTreeMap::new();
            e.insert("error", m.as_str());
            io.err.push_str(&json::compact(&e));
        } else {
            io.err.push_str(&format!("오류: {m}\n"));
        }
    }
    (io.out, io.err, code)
}

/// 지금을 고정하는 환경 변수. RFC 3339 시각이다. 대조 시험이 주·일 경계를 날짜에 기대지 않고 재현하려고 쓴다.
pub const NOW_ENV: &str = "ONTOLOGY_NOW";

/// 이 기계의 시간대와 지금으로 환경을 만든다. `ONTOLOGY_NOW`가 있으면 지금 대신 그 시각을 쓴다.
pub fn system_env() -> Result<Env, String> {
    let now = match std::env::var(NOW_ENV) {
        Ok(v) => v
            .parse()
            .map_err(|e| format!("{NOW_ENV}={v}: 시각으로 읽지 못했습니다: {e}"))?,
        Err(_) => Timestamp::now(),
    };
    Ok(Env {
        clock: Clock::system(),
        now,
    })
}

/// 파일을 읽지 못한 오류를 Go 글자로 만드는 보조 함수(테스트용 공개).
pub fn open_error(path: &str, e: &std::io::Error) -> String {
    path_error("open", path, e)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Env {
        Env {
            clock: Clock::with_tz("Asia/Seoul"),
            now: "2026-12-09T06:30:00Z".parse().unwrap(),
        }
    }

    fn go(args: &[&str]) -> (String, String, i32) {
        let a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        cli(&a, &env())
    }

    #[test]
    fn version_prints_contract() {
        let (out, err, code) = go(&["version"]);
        assert_eq!((code, err.as_str()), (0, ""));
        assert!(
            out.starts_with("ontology v") && out.ends_with(" json_contract=1\n"),
            "{out}"
        );
        let (out, _, _) = go(&["-json", "version"]);
        assert!(
            out.starts_with("{\"version\":\"v") && out.ends_with("\"json_contract\":1}\n"),
            "{out}"
        );
        assert_eq!(go(&["version", "x"]).2, 1);
        assert_eq!(go(&["-csv", "version"]).2, 1);
    }

    #[test]
    fn clean_path_matches_go() {
        assert_eq!(clean_path("a//b/./c/"), "a/b/c");
        assert_eq!(clean_path("./a"), "a");
        assert_eq!(clean_path("a/../.."), "..");
        assert_eq!(clean_path("/a/../.."), "/");
        assert_eq!(clean_path("./x/*/.factory"), "x/*/.factory");
    }

    #[test]
    fn json_error_is_one_compact_line() {
        let (out, err, code) = go(&["-json", "-nope", "list", "run"]);
        assert_eq!((out.as_str(), code), ("", 1));
        assert!(
            err.starts_with("{\"error\":\"flag provided but not defined: -nope\"}\n"),
            "{err}"
        );
        assert_eq!(err.matches('\n').count(), 1);
    }

    #[test]
    fn usage_goes_before_error_line() {
        let (_, err, code) = go(&["-nope"]);
        assert_eq!(code, 1);
        assert!(err.starts_with("flag provided but not defined: -nope\n사용법: ontology "));
        assert!(err.ends_with("\n오류: flag provided but not defined: -nope\n"));
        let (_, err, _) = go(&["-h"]);
        assert!(
            err.starts_with("사용법: ontology ") && err.ends_with("\n오류: flag: help requested\n")
        );
    }

    #[test]
    fn missing_schema_is_go_open_error() {
        let (_, err, code) = go(&["-s", "/없는/스키마.yaml", "types"]);
        assert_eq!(code, 1);
        assert_eq!(
            err,
            "오류: open /없는/스키마.yaml: no such file or directory\n"
        );
    }

    #[test]
    fn empty_ratio_is_rejected_before_schema() {
        let (_, err, code) = go(&["-ratio", " ", "count"]);
        assert_eq!(code, 1);
        assert_eq!(
            err,
            "오류: -ratio에 조건을 적습니다 (예: -ratio 'reverted_at!=')\n"
        );
    }

    #[test]
    fn join_errs_joins_with_newline() {
        assert_eq!(
            join_errs(Some("a".into()), Some("b".into())).as_deref(),
            Some("a\nb")
        );
        assert_eq!(join_errs(None, Some("b".into())).as_deref(), Some("b"));
        assert_eq!(join_errs(None, None), None);
    }

    #[test]
    fn exit_codes() {
        assert_eq!(exit_code(&Ok(())), 0);
        assert_eq!(exit_code(&Err(Fail::Found)), 3);
        assert_eq!(exit_code(&Err(Fail::Msg("x".into()))), 1);
    }
}
