//! 프로젝트마다 저널에서 지난 소식을 읽어 메시지 하나로 모아 보낸다. Go `cmd/factory/digest.go`.
//!
//! 일감 창구와 결과물 창구에는 묻지 않는다. 소식이 없으면 보내지 않는다.

use std::io::Write;
use std::path::{Path, PathBuf};

use jiff::{Timestamp, Zoned};

use super::status::read_journal;
use super::{base_env, notifier, print, project_name, read_since, since_arg};
use super::{Failure, Opening, Project};
use crate::config::DigestConfig;
use crate::io::{draft, host};
use crate::judge::outgoing::{Masker, Secrets};
use crate::judge::plan::{digest_message, News, NewsEntry, ProjectNews};
use crate::roles::Cancel;

/// 읽지 못한 프로젝트는 메시지에 적어 보내고 오류로 끝낸다.
pub(super) fn command(
    cx: &Cancel,
    folder: &Path,
    configs: &[PathBuf],
    args: &[String],
    out: &mut dyn Write,
    base: &Masker,
) -> Result<(), Failure> {
    let fail = |why: &str| Failure::Error(base.text(why));
    let now = host::now();
    let since = since_arg("digest", args).and_then(|text| read_since(&text, &now));
    let since = since.map_err(|e| fail(&e))?;
    let since =
        since.ok_or_else(|| fail("digest에는 -since가 필요합니다 (예: digest -since 7d)"))?;

    let mut secrets: Vec<(String, String)> = base_env()?;
    let (to, url) = read_target(folder).map_err(|e| fail(&e))?;
    if !url.is_empty() {
        secrets.push((to.notifier.url_env.clone(), url.clone()));
    }
    let mut projects = Vec::new();
    for path in configs {
        let (news, settles) = match Project::read(path, &Opening::default()) {
            Err(why) => (Err(why), false),
            Ok(project) => {
                secrets.extend(project.secret_pairs());
                (project.news(&since), project.settles())
            }
        };
        projects.push(ProjectNews {
            name: project_name(path),
            news,
            settles,
        });
    }
    // 한 메시지에 여러 프로젝트의 글이 들어가므로 모든 프로젝트의 비밀값을 가린다
    let masker = Masker::new(&secrets.into_iter().collect::<Secrets>());
    let mut failed = Vec::new();
    for p in &projects {
        if let Err(why) = &p.news {
            failed.push(format!("{}: {why}", p.name));
        }
    }
    let Some(message) = digest_message(&since, now.timestamp(), &projects) else {
        let (since, n) = (since.strftime("%Y-%m-%d %H:%M"), projects.len());
        let none = format!("{since} 이후의 소식이 없어 보내지 않았습니다 (프로젝트 {n}개)");
        return print(out, &none, &masker);
    };
    print(out, &message, &masker)?;
    let log = match to.notifier.path.as_str() {
        "" => "digest.log",
        path => path,
    };
    let sent = notifier(&to.notifier, &url, draft::join(folder, log)).and_then(|to| {
        to.notify(cx, &masker.text(&message))
            .map_err(|e| e.to_string())
    });
    if let Err(why) = sent {
        failed.insert(0, format!("요약을 보내지 못했습니다: {why}"));
    }
    if failed.is_empty() {
        return Ok(());
    }
    Err(Failure::Error(masker.text(&failed.join("\n"))))
}

/// 요약을 보낼 곳과, 웹훅이면 그 주소다.
fn read_target(folder: &Path) -> Result<(DigestConfig, String), String> {
    let path = draft::join(folder, "digest.yaml");
    let read = host::read_config(&path).map_err(|e| e.to_string());
    let read = read.and_then(|text| {
        DigestConfig::parse(&path.to_string_lossy(), &text).map_err(|e| e.to_string())
    });
    let config = read.map_err(|e| {
        format!(
            "요약을 보낼 곳을 읽지 못했습니다 (-C 폴더의 digest.yaml에 notifier를 적습니다): {e}"
        )
    })?;
    let name = &config.notifier.url_env;
    let url = match name.as_str() {
        "" => String::new(),
        name => host::env(name)?,
    };
    let env = [(name.clone(), url.clone())].into_iter().collect();
    let checked = config.notifier.checked(&env);
    checked.map_err(|e| format!("digest.yaml: {e}"))?;
    Ok((config, url))
}

impl Project {
    /// `since` 뒤의 소식이다. 저널이 없으면 소식이 없는 것이고 만들지 않는다.
    fn news(&self, since: &Zoned) -> Result<News, String> {
        self.checked()?;
        let from = since.timestamp().as_millisecond();
        let read = read_journal(&self.journal(), |journal| journal.digest(from))?;
        let entries = |found: Vec<journal::Entry>| found.into_iter().map(entry).collect();
        Ok(News {
            published: entries(read.published),
            handed: entries(read.handed),
            waiting: entries(read.waiting),
            merged: entries(read.merged),
            closed: entries(read.closed),
        })
    }
}

fn entry(e: journal::Entry) -> NewsEntry {
    NewsEntry {
        task_id: e.task_id,
        title: e.title,
        outcome: e.outcome,
        url: e.url,
        ended: Timestamp::from_millisecond(e.ended_at).unwrap_or(Timestamp::MIN),
        cause: e.cause,
        merged_as_pushed: match e.merged_head.as_str() {
            "" => None,
            head => Some(head == "same"),
        },
    }
}
