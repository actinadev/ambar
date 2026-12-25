//! Announces submits in a Discord channel through a webhook (DESIGN §6, *What a host does by itself*).
//! Blocking, and possibly for minutes: never on an async task, and never while holding the server,
//! whose data directory would stay locked.

use crate::host::{HostConfig, Pace, discord_view, read_config, settings, update_config};
use crate::web;
use ambar_core::model::{ChangeInfo, ProjectInfo, Secret};
use ambar_core::{AmbarError, Code, Result};
use ambar_server::Server;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

/// New changes of a project that get a message each; more become one.
const MOST: u64 = 5;
const NAMES: u64 = 5;
const TRIES: u32 = 3;
const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Lang {
    #[default]
    En,
    Tr,
}

/// Part of `<data>/host.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Discord {
    /// Whoever has it can post to the channel.
    pub webhook: Secret,
    #[serde(default)]
    pub lang: Lang,
    /// Why the last message was not posted.
    #[serde(default)]
    pub error: Option<AmbarError>,
}

impl Discord {
    /// Discord does not know the webhook any more, so there is no use in trying until it is set anew.
    fn gone(&self) -> bool {
        self.error.as_ref().is_some_and(|e| e.code == Code::NotFound)
    }
}

// ───────────────────────────── the op ─────────────────────────────

#[derive(Deserialize)]
pub struct Args {
    #[serde(default)]
    webhook: Option<Secret>,
    #[serde(default)]
    lang: Option<Lang>,
    #[serde(default)]
    off: Option<bool>,
    #[serde(default)]
    test: Option<bool>,
    #[serde(default)]
    pub data: Option<String>,
}

pub fn op(data: &Path, a: Args) -> Result<Value> {
    let cfg = settings(data)?;
    let test = a.test == Some(true);
    if a.off == Some(true) {
        if a.webhook.is_some() || a.lang.is_some() || test {
            return Err(AmbarError::invalid("Switching the announcements off goes with nothing else."));
        }
        update_config(data, |c| c.discord = None)?;
    } else if let Some(w) = a.webhook {
        let lang = a.lang.or(cfg.discord.map(|d| d.lang)).unwrap_or_default();
        let webhook = Secret(address(&w.0)?);
        // Once: somebody is waiting for the answer.
        post(&web::client(TIMEOUT, 0)?, &webhook, &greeting(lang, &cfg.name), 1, &Pace::default())?;
        update_config(data, |c| c.discord = Some(Discord { webhook, lang, error: None }))?;
    } else if a.lang.is_some() || test {
        let Some(d) = cfg.discord else {
            return Err(AmbarError::new(Code::NotFound, "Discord is not connected.").hint("Connect it with `ambar discord connect`."));
        };
        let lang = a.lang.unwrap_or(d.lang);
        update_config(data, |c| {
            if let Some(d) = &mut c.discord {
                d.lang = lang;
            }
        })?;
        if test {
            let r = web::client(TIMEOUT, 0).and_then(|http| post(&http, &d.webhook, &trial(lang, &cfg.name), 1, &Pace::default()));
            note(data, &d.webhook, &r)?;
            r?;
        }
    }
    let v = discord_view(&settings(data)?);
    Ok(json!({"on": !v.is_null(), "lang": v["lang"], "error": v["error"]}))
}

// ───────────────────────────── posting ─────────────────────────────

/// The address to post to, if `webhook` is one of Discord. Nothing else is ever called, and what is
/// wrong is not repeated: it may still be most of a secret.
fn address(webhook: &str) -> Result<String> {
    let bad = || {
        AmbarError::invalid("This is not the address of a Discord webhook.").hint(
            "In Discord, open the channel's settings, Integrations, Webhooks, and copy the webhook URL. \
             It looks like https://discord.com/api/webhooks/NUMBER/LETTERS.",
        )
    };
    let url = webhook.trim();
    let (origin, path) = match url.strip_prefix("https://").and_then(|r| r.split_once('/')) {
        // The old name of the same site.
        Some(("discordapp.com", path)) => ("https://discord.com".into(), path),
        Some((host, path)) if ["discord.com", "ptb.discord.com", "canary.discord.com"].contains(&host) => (format!("https://{host}"), path),
        _ => local(url).ok_or_else(bad)?,
    };
    let mut parts: Vec<&str> = path.split('/').collect();
    let digits = |s: &str| !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit());
    if parts.len() == 5 && parts[1].strip_prefix('v').is_some_and(digits) {
        parts.remove(1);
    }
    let token = |s: &str| !s.is_empty() && s.len() <= 200 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    match parts[..] {
        ["api", "webhooks", id, t] if digits(id) && token(t) => Ok(format!("{origin}/{path}")),
        _ => Err(bad()),
    }
}

/// Stands in for Discord in tests; not in a released program.
fn local(url: &str) -> Option<(String, &str)> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let (port, path) = url.strip_prefix("http://127.0.0.1:")?.split_once('/')?;
    Some((format!("http://127.0.0.1:{}", port.parse::<u16>().ok()?), path))
}

fn post(http: &reqwest::blocking::Client, webhook: &Secret, message: &Value, tries: u32, pace: &Pace) -> Result<()> {
    let url = address(&webhook.0)?;
    let mut n = 1;
    loop {
        let (error, wait) = match http.post(&url).json(message).send() {
            Err(e) => (web::unreachable("Discord", e), pace.again * n),
            Ok(r) => match r.status().as_u16() {
                200 | 204 => return Ok(()),
                401 | 403 | 404 => {
                    return Err(AmbarError::new(Code::NotFound, "Discord does not know this webhook, or no longer.")
                        .hint("Create a new webhook in the channel's settings in Discord, then connect it with `ambar discord connect`."));
                }
                429 => (
                    AmbarError::new(Code::RateLimited, "Discord gets too many messages through this webhook right now.")
                        .hint("Wait a minute, then try again."),
                    retry_after(r).unwrap_or(pace.again * n).min(pace.longest),
                ),
                s @ 500.. => (
                    AmbarError::new(Code::Offline, format!("Discord has a problem of its own (HTTP {s})."))
                        .hint("Try again later; https://discordstatus.com shows how it is doing."),
                    pace.again * n,
                ),
                s => return Err(AmbarError::internal(format!("Discord did not take the message (HTTP {s})."))),
            },
        };
        if n >= tries {
            return Err(error);
        }
        std::thread::sleep(wait);
        n += 1;
    }
}

/// How long a 429 asks to wait: `retry_after` in the body is exact, the header has whole seconds.
fn retry_after(r: reqwest::blocking::Response) -> Option<Duration> {
    let header = r.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse::<f64>().ok());
    let mut body = Vec::new();
    let _ = r.take(16 << 10).read_to_end(&mut body);
    let exact = serde_json::from_slice::<Value>(&body).ok().and_then(|v| v["retry_after"].as_f64());
    Duration::try_from_secs_f64(exact.or(header)?).ok()
}

/// Whether `webhook` is the one that is connected.
fn uses(c: &HostConfig, webhook: &Secret) -> bool {
    c.discord.as_ref().is_some_and(|d| d.webhook == *webhook)
}

/// Posts messages in order, and keeps the reason of a failure for the owner of the server. Ends when
/// the webhook is gone, or disconnected here meanwhile.
pub fn deliver(data: &Path, discord: &Discord, messages: &[Value], pace: &Pace) {
    let http = web::client(TIMEOUT, 0);
    for m in messages {
        if read_config(data).is_some_and(|c| !uses(&c, &discord.webhook)) {
            return;
        }
        let r = http.as_ref().map_err(Clone::clone).and_then(|http| post(http, &discord.webhook, m, TRIES, pace));
        if let Err(e) = &r {
            tracing::warn!("not announced on Discord: {}", e.message);
        }
        if let Err(e) = note(data, &discord.webhook, &r) {
            tracing::warn!("host.json: {}", e.message);
        }
        if r.is_err_and(|e| e.code == Code::NotFound) {
            return;
        }
    }
}

/// Records how posting to `webhook` went, unless another one is set by now.
fn note(data: &Path, webhook: &Secret, r: &Result<()>) -> Result<()> {
    let error = r.as_ref().err();
    // Usually there is nothing to change, and no reason to write.
    if read_config(data).is_some_and(|c| !uses(&c, webhook) || (error.is_none() && c.discord.is_some_and(|d| d.error.is_none()))) {
        return Ok(());
    }
    update_config(data, |c| {
        if uses(c, webhook)
            && let Some(d) = &mut c.discord
        {
            d.error = error.cloned();
        }
    })
    .map(drop)
}

// ───────────────────────────── what is new ─────────────────────────────

/// The last change of every project.
pub fn heads(server: &Server) -> Result<HashMap<i64, u64>> {
    Ok(server.projects()?.into_iter().map(|p| (p.id, p.head)).collect())
}

/// The messages for everything after `heads`, which moves on. Without a webhook that works, what is
/// new is passed over: connecting Discord later does not announce the past.
pub fn news(server: &Server, heads: &mut HashMap<i64, u64>, discord: Option<Discord>) -> Option<(Discord, Vec<Value>)> {
    let projects = server.projects().inspect_err(|e| tracing::warn!("Discord: {}", e.message)).ok()?;
    let discord = discord.filter(|d| !d.gone());
    let mut messages = Vec::new();
    for p in projects {
        let seen = heads.entry(p.id).or_insert(0);
        if p.head <= *seen {
            continue;
        }
        let Some(d) = &discord else {
            *seen = p.head;
            continue;
        };
        match project_news(server, &p, *seen, d.lang) {
            Ok((m, last)) => {
                messages.extend(m);
                *seen = last;
            }
            // Announced with the next submit.
            Err(e) => tracing::warn!("Discord: {}", e.message),
        }
    }
    discord.filter(|_| !messages.is_empty()).map(|d| (d, messages))
}

fn project_news(server: &Server, p: &ProjectInfo, seen: u64, lang: Lang) -> Result<(Vec<Value>, u64)> {
    let new = server.changes_after(p.id, seen, MOST + 1)?;
    let Some(last) = new.last().map(|c| c.change) else { return Ok((vec![], seen)) };
    if new.len() as u64 > MOST {
        return Ok((vec![many(lang, &p.name, &new[1..], seen + 1)], last));
    }
    let messages = new.iter().map(|c| Ok(one(lang, &p.name, c, &server.change_paths(p.id, c.change, NAMES)?))).collect::<Result<_>>()?;
    Ok((messages, last))
}

// ───────────────────────────── the messages ─────────────────────────────

fn one(lang: Lang, project: &str, c: &ChangeInfo, paths: &[String]) -> Value {
    let (user, project) = (text(&c.user, 40), text(project, 64));
    let message = match (text(&c.message, 600), lang) {
        (m, _) if !m.is_empty() => m,
        (_, Lang::En) => "(no message)".into(),
        (_, Lang::Tr) => "(açıklama yazılmamış)".into(),
    };
    let names: Vec<String> = paths.iter().map(|p| text(p.rsplit('/').next().unwrap_or(p), 80)).collect();
    let (names, more) = (names.join(", "), c.files.saturating_sub(paths.len() as u64));
    let files = match lang {
        Lang::En => {
            let s = if c.files == 1 { "" } else { "s" };
            let more = if more > 0 { format!(" and {more} more") } else { String::new() };
            format!("{} file{s}: {names}{more}", c.files)
        }
        Lang::Tr => {
            let more = if more > 0 { format!(" ve {more} dosya daha") } else { String::new() };
            format!("{} dosya: {names}{more}", c.files)
        }
    };
    let (title, mut footer, agent) = match lang {
        Lang::En => (format!("{user} submitted to {project}"), format!("Change #{}", c.change), "AI agent"),
        Lang::Tr => (format!("{user}, {project} projesine gönderdi"), format!("Gönderim #{}", c.change), "Yapay zekâ ajanı"),
    };
    if let Some(a) = &c.agent {
        // Discord shows a footer as it is.
        footer = format!("{footer} · {agent}: {}", cut(a, 64));
    }
    embed(title, format!("{message}\n\n{files}"), Some(footer))
}

/// For more changes than anybody wants to read one by one: `newest` are listed, `first` is the
/// number of the first one.
fn many(lang: Lang, project: &str, newest: &[ChangeInfo], first: u64) -> Value {
    let project = text(project, 64);
    let last = newest.last().map_or(first, |c| c.change);
    let total = last + 1 - first;
    let earlier = total.saturating_sub(newest.len() as u64);
    let mut lines: Vec<String> = newest
        .iter()
        .map(|c| {
            let message = text(c.message.trim().lines().next().unwrap_or_default(), 100);
            let sep = if message.is_empty() { "" } else { ": " };
            format!("**#{}** {}{sep}{message}", c.change, text(&c.user, 40))
        })
        .collect();
    let (title, footer, before) = match lang {
        Lang::En => {
            (format!("{total} new changes in {project}"), format!("Changes #{first} to #{last}"), format!("After {earlier} earlier ones:"))
        }
        Lang::Tr => (
            format!("{project} projesinde {total} yeni gönderim"),
            format!("Gönderim #{first} - #{last}"),
            format!("Önceki {earlier} gönderimden sonra:"),
        ),
    };
    if earlier > 0 {
        lines.insert(0, before);
    }
    embed(title, lines.join("\n"), Some(footer))
}

fn greeting(lang: Lang, server: &str) -> Value {
    let server = text(server, 64);
    let (title, body) = match lang {
        Lang::En => ("Ambar is connected", format!("Whatever the team submits to {server} is announced here from now on.")),
        Lang::Tr => ("Ambar bağlandı", format!("Ekibin {server} sunucusuna gönderdiği her şey bundan sonra burada duyurulacak.")),
    };
    embed(title.into(), body, None)
}

fn trial(lang: Lang, server: &str) -> Value {
    let server = text(server, 64);
    let (title, body) = match lang {
        Lang::En => ("A test from Ambar", format!("It works: submits to {server} are announced here.")),
        Lang::Tr => ("Ambar'dan deneme mesajı", format!("Çalışıyor: {server} sunucusuna gönderilenler burada duyuruluyor.")),
    };
    embed(title.into(), body, None)
}

fn embed(title: String, description: String, footer: Option<String>) -> Value {
    let mut e = json!({"title": title, "description": description});
    if let Some(f) = footer {
        e["footer"] = json!({"text": f});
    }
    // Nobody can be pinged with a commit message, whatever slips through the escaping.
    json!({"embeds": [e], "allowed_mentions": {"parse": []}})
}

/// Text of a user, shown as it is: no formatting, links, mentions or emoji codes.
fn text(s: &str, most: usize) -> String {
    let mut out = String::new();
    for c in cut(s, most).chars() {
        if "\\*_~`|<>@#:[]()-".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// At most `most` characters, without control characters other than line breaks.
fn cut(s: &str, most: usize) -> String {
    let clean = || s.trim().chars().filter(|c| *c == '\n' || !c.is_control());
    if clean().count() <= most {
        return clean().collect();
    }
    clean().take(most - 1).chain(['…']).collect()
}

#[cfg(test)]
#[path = "../tests/common/webhook.rs"]
pub mod mock;

#[cfg(test)]
mod tests {
    use super::mock::{TOKEN, Webhook, title};
    use super::*;

    const FAST: Duration = Duration::from_millis(5);

    #[test]
    fn only_discord_is_ever_called() {
        for (given, url) in [
            ("https://discord.com/api/webhooks/123/aB_-9", "https://discord.com/api/webhooks/123/aB_-9"),
            ("  https://ptb.discord.com/api/v10/webhooks/123/x \n", "https://ptb.discord.com/api/v10/webhooks/123/x"),
            ("https://canary.discord.com/api/webhooks/1/x", "https://canary.discord.com/api/webhooks/1/x"),
            ("https://discordapp.com/api/webhooks/1/x", "https://discord.com/api/webhooks/1/x"),
        ] {
            assert_eq!(address(given).unwrap(), url);
        }
        for bad in [
            "",
            "https://discord.com",
            "discord.com/api/webhooks/1/geheim",
            "http://discord.com/api/webhooks/1/geheim",
            "https://discord.com.evil.example/api/webhooks/1/geheim",
            "https://evil.example/api/webhooks/1/geheim",
            "https://sub.discord.com/api/webhooks/1/geheim",
            "https://discord.com:8443/api/webhooks/1/geheim",
            "https://discord.com@evil.example/api/webhooks/1/geheim",
            "https://user:pw@discord.com/api/webhooks/1/geheim",
            "https://discord.com\\@evil.example/api/webhooks/1/geheim",
            "https://discord.com/api/webhooks/1/geheim?wait=true",
            "https://discord.com/api/webhooks/1/geheim#x",
            "https://discord.com/api/webhooks/1/geheim/",
            "https://discord.com/api/webhooks/1/geheim/slack",
            "https://discord.com/api/webhooks/1/../../geheim",
            "https://discord.com/api/webhooks/1/geheim%2f..",
            "https://discord.com/api/webhooks/1/geheim x",
            "https://discord.com/api/webhooks/x/geheim",
            "https://discord.com/api/webhooks//geheim",
            "https://discord.com/api/webhooks/1/",
            "https://discord.com/api/vx/webhooks/1/geheim",
            "https://discord.com/api/v10/v10/webhooks/1/geheim",
            "https://discord.com//api/webhooks/1/geheim",
            "https://127.0.0.1:1/api/webhooks/1/geheim",
            "http://127.0.0.1/api/webhooks/1/geheim",
            "http://127.0.0.1:99999/api/webhooks/1/geheim",
            "http://127.0.0.1:1@evil.example/api/webhooks/1/geheim",
            "http://localhost:1/api/webhooks/1/geheim",
        ] {
            let e = address(bad).expect_err(bad);
            assert!(e.code == Code::Invalid && !format!("{e:?}").contains("geheim"), "{bad}: {e:?}");
        }
        // For tests only.
        assert_eq!(address("http://127.0.0.1:81/api/webhooks/1/x").is_ok(), cfg!(debug_assertions));
    }

    fn change(n: u64, message: &str, agent: Option<&str>, files: u64) -> ChangeInfo {
        ChangeInfo { change: n, user: "deniz".into(), agent: agent.map(Into::into), message: message.into(), time: 0, files }
    }

    fn shown(m: &Value) -> [&str; 3] {
        let e = &m["embeds"][0];
        [title(m), e["description"].as_str().unwrap(), e["footer"]["text"].as_str().unwrap_or_default()]
    }

    #[test]
    fn messages_in_both_languages() {
        let paths: Vec<String> = ["Content/A.uasset", "B.png", "x/c.txt", "d", "e"].map(Into::into).into();
        let c = change(12, " Door fixed\n", None, 8);
        let m = one(Lang::En, "Island", &c, &paths);
        assert_eq!(
            shown(&m),
            ["deniz submitted to Island", "Door fixed\n\n8 files: A.uasset, B.png, c.txt, d, e and 3 more", "Change #12"]
        );
        assert_eq!(m["allowed_mentions"], json!({"parse": []}));
        assert_eq!(
            shown(&one(Lang::Tr, "Island", &c, &paths)),
            ["deniz, Island projesine gönderdi", "Door fixed\n\n8 dosya: A.uasset, B.png, c.txt, d, e ve 3 dosya daha", "Gönderim #12"]
        );
        let c = change(3, " \n", Some("claude-code"), 1);
        assert_eq!(
            shown(&one(Lang::En, "I", &c, &paths[1..2]))[1..],
            ["(no message)\n\n1 file: B.png", "Change #3 · AI agent: claude-code"]
        );
        assert_eq!(
            shown(&one(Lang::Tr, "I", &c, &paths[1..2]))[1..],
            ["(açıklama yazılmamış)\n\n1 dosya: B.png", "Gönderim #3 · Yapay zekâ ajanı: claude-code"]
        );

        let new = [change(8, "a\nmore", None, 1), change(9, "", None, 1)];
        assert_eq!(
            shown(&many(Lang::En, "I", &new, 4)),
            ["6 new changes in I", "After 4 earlier ones:\n**#8** deniz: a\n**#9** deniz", "Changes #4 to #9"]
        );
        assert_eq!(
            shown(&many(Lang::Tr, "I", &new, 4)),
            ["I projesinde 6 yeni gönderim", "Önceki 4 gönderimden sonra:\n**#8** deniz: a\n**#9** deniz", "Gönderim #4 - #9"]
        );
        for lang in [Lang::En, Lang::Tr] {
            assert!(greeting(lang, "*S*").to_string().contains(r"\\*S\\*") && trial(lang, "S").to_string().contains('S'));
        }
    }

    #[test]
    fn user_text_is_shown_as_it_is_and_short() {
        assert_eq!(text("**b** _i_ `c` ~~s~~ ||x||", 99), r"\*\*b\*\* \_i\_ \`c\` \~\~s\~\~ \|\|x\|\|");
        assert_eq!(text("<@1> @everyone [a](https://b) # h", 99), r"\<\@1\> \@everyone \[a\]\(https\://b\) \# h");
        assert_eq!(text(r"\*", 99), r"\\\*");
        assert_eq!(text("a\r\n\u{1b}[0mb\u{0}", 99), "a\n\\[0mb");
        assert_eq!(cut("şğü", 3), "şğü");
        assert_eq!(cut("şğüi", 3), "şğ…");
        // A cut never leaves half an escape behind.
        assert_eq!(text("****", 3), r"\*\*…");

        // The worst there is stays below Discord's limits, counted in UTF-16.
        for filler in ["*", "😀"] {
            let long = filler.repeat(5000);
            let c = ChangeInfo { user: long.clone(), ..change(1 << 60, &long, Some(&long), 1 << 60) };
            for lang in [Lang::En, Lang::Tr] {
                for m in [one(lang, &long, &c, &vec![long.clone(); 5]), many(lang, &long, &vec![c.clone(); 5], 1), greeting(lang, &long)] {
                    for (s, limit) in shown(&m).into_iter().zip([256, 4096, 2048]) {
                        assert!(s.encode_utf16().count() <= limit, "{} > {limit}: {s}", s.encode_utf16().count());
                    }
                }
            }
        }
    }

    /// A hosted server connected to `url`, not running.
    fn connected(url: &str) -> (tempfile::TempDir, Discord) {
        let dir = tempfile::tempdir().unwrap();
        let d = Discord { webhook: Secret(url.into()), lang: Lang::En, error: None };
        Server::init(dir.path(), "S").unwrap();
        let cfg = json!({"name": "S", "user": "u", "port": 7421, "discord": d});
        std::fs::write(dir.path().join("host.json"), cfg.to_string()).unwrap();
        (dir, d)
    }

    fn error(data: &Path) -> Option<AmbarError> {
        // Whatever is stored may be shown.
        let e = read_config(data).unwrap().discord.unwrap().error;
        assert!(!format!("{e:?}").contains(TOKEN), "{e:?}");
        e
    }

    fn post_all(dir: &tempfile::TempDir, d: &Discord, titles: &[&str]) {
        let mut pace = Pace::default();
        (pace.again, pace.longest) = (FAST, FAST);
        let messages: Vec<Value> = titles.iter().map(|t| embed(t.to_string(), "x".into(), None)).collect();
        deliver(dir.path(), d, &messages, &pace);
    }

    #[test]
    fn a_busy_discord_gets_every_message_once_and_in_order() {
        // An hour would be asked for once; it waits for as long as `longest` says.
        let hook = Webhook::start(|n| match n {
            1 => (429, r#"{"message": "slow down", "retry_after": 3600.5}"#.into()),
            2 => (502, String::new()),
            _ => (204, String::new()),
        });
        let (dir, d) = connected(&hook.url);
        post_all(&dir, &d, &["a", "b", "c"]);
        assert_eq!(hook.seen().iter().map(title).collect::<Vec<_>>(), ["a", "b", "b", "b", "c"]);
        assert!(error(dir.path()).is_none());
    }

    #[test]
    fn retry_after_is_understood() {
        for (body, ms) in [(r#"{"retry_after": 0.25}"#, Some(250)), ("<html>", None), (r#"{"retry_after": -1}"#, None), ("{}", None)] {
            let hook = Webhook::start(move |_| (429, body.into()));
            let r = web::client(TIMEOUT, 0).unwrap().post(&hook.url).json(&json!({})).send().unwrap();
            assert_eq!(retry_after(r), ms.map(Duration::from_millis), "{body}");
        }
    }

    #[test]
    fn a_message_is_dropped_after_three_tries_and_the_reason_kept() {
        let hook = Webhook::start(|n| (if n < 3 { 500 } else { 200 }, String::new()));
        let (dir, d) = connected(&hook.url);
        post_all(&dir, &d, &["a"]);
        assert_eq!(hook.seen().len(), 3);
        assert_eq!(error(dir.path()).unwrap().code, Code::Offline);
        // Not a reason to give up on the next one, which clears the error.
        post_all(&dir, &d, &["b"]);
        assert!(hook.seen().len() == 4 && error(dir.path()).is_none());

        // Refused for good: once is enough, and a redirect is not followed.
        for status in [400, 302] {
            let hook = Webhook::start(move |_| (status, String::new()));
            let (dir, d) = connected(&hook.url);
            post_all(&dir, &d, &["a"]);
            assert_eq!((hook.seen().len(), error(dir.path()).unwrap().code), (1, Code::Internal));
        }

        // Nobody there at all.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (dir, d) = connected(&format!("http://127.0.0.1:{port}/api/webhooks/1/{TOKEN}"));
        post_all(&dir, &d, &["a"]);
        assert_eq!(error(dir.path()).unwrap().code, Code::Offline);
    }

    #[test]
    fn a_deleted_webhook_is_left_alone() {
        for status in [401, 403, 404] {
            let hook = Webhook::start(move |_| (status, String::new()));
            let (dir, d) = connected(&hook.url);
            post_all(&dir, &d, &["a", "b"]);
            assert_eq!(hook.seen().len(), 1);
            assert_eq!(error(dir.path()).unwrap().code, Code::NotFound);
            // The next submit does not even try.
            assert!(read_config(dir.path()).unwrap().discord.unwrap().gone());
        }
    }

    /// Another webhook is connected while a message is on its way: the answer does not mark the new
    /// one, and what was waiting for the old one is not posted.
    #[test]
    fn a_replaced_webhook_gets_nothing_more() {
        for status in [204, 404] {
            let (tell, told) = std::sync::mpsc::channel::<std::path::PathBuf>();
            let hook = Webhook::start(move |_| {
                let data = told.recv().unwrap();
                update_config(&data, |c| c.discord.as_mut().unwrap().webhook = Secret("another".into())).unwrap();
                (status, String::new())
            });
            let (dir, d) = connected(&hook.url);
            tell.send(dir.path().into()).unwrap();
            post_all(&dir, &d, &["a", "b"]);
            assert_eq!(hook.seen().len(), 1);
            assert!(error(dir.path()).is_none());
        }
    }

    #[test]
    fn connect_look_test_and_off() {
        let hook = Webhook::start(|n| (if n == 2 { 404 } else { 204 }, String::new()));
        let (dir, _) = connected("x");
        let run = |v: Value| op(dir.path(), serde_json::from_value(v).unwrap());
        assert_eq!(run(json!({"off": true})).unwrap(), json!({"on": false, "lang": null, "error": null}));
        assert_eq!(run(json!({"test": true})).unwrap_err().code, Code::NotFound);
        assert_eq!(run(json!({"webhook": "https://evil.example/api/webhooks/1/x"})).unwrap_err().code, Code::Invalid);

        assert_eq!(
            run(json!({"webhook": format!(" {}\n", hook.url), "lang": "tr"})).unwrap(),
            json!({"on": true, "lang": "tr", "error": null})
        );
        assert_eq!(title(&hook.seen()[0]), "Ambar bağlandı");
        assert_eq!(run(json!({"lang": "en"})).unwrap()["lang"], "en");
        assert_eq!(hook.seen().len(), 1, "another language needs no message");
        run(json!({"test": true})).unwrap();
        assert_eq!(title(&hook.seen()[1]), "A test from Ambar");
        // Deleted in Discord: said now, and remembered.
        let e = run(json!({"test": true})).unwrap_err();
        assert!(e.code == Code::NotFound && !format!("{e:?}").contains(TOKEN), "{e:?}");
        assert_eq!(run(json!({})).unwrap()["error"]["code"], "not_found");
        run(json!({"test": true})).unwrap();
        assert!(run(json!({})).unwrap()["error"].is_null());

        // A webhook that does not work does not replace one that does.
        let dead = Webhook::start(|_| (404, String::new()));
        assert_eq!(run(json!({"webhook": dead.url})).unwrap_err().code, Code::NotFound);
        assert_eq!(read_config(dir.path()).unwrap().discord.unwrap().webhook.0, hook.url);
        assert_eq!(run(json!({"off": true, "test": true})).unwrap_err().code, Code::Invalid);
        run(json!({"off": true})).unwrap();
        assert!(!std::fs::read_to_string(dir.path().join("host.json")).unwrap().contains(TOKEN));
    }
}
