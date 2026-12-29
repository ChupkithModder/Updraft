//! What was found while testing a game or an app: a page with a picture for every finding.
use crate::config;
use crate::util::*;
use base64::Engine as _;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

struct Report {
    title: String,
    path: PathBuf,
    began: Instant,
    last: Instant,
    found: Vec<(u64, String, String)>,
}

static NOW: Mutex<Option<Report>> = Mutex::new(None);

fn safe(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Letters and digits only, fit for a file name.
fn plain(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' }).collect();
    clip(&t, 40).trim_end_matches('…').trim().replace(' ', "-")
}

const STYLE: &str = "body{margin:0;background:#faf9f5;color:#1f1e1d;font:16px/1.5 'Segoe UI',sans-serif}main{max-width:860px;margin:0 auto;padding:56px 24px 96px}h1{font-size:28px;font-weight:600;margin:0}header p{color:#6b6963;margin:4px 0 40px}section{padding:28px 0;border-top:1px solid #e3e0d6}h2{font-size:18px;font-weight:600;margin:0 0 14px}h2 span{color:#d97757;margin-right:10px}img{width:100%;border-radius:8px;display:block}time{color:#6b6963;font-size:14px;display:block;margin-top:8px}";

fn page(r: &Report, date: &str) -> String {
    let items: String = r.found.iter().enumerate().map(|(i, (s, t, pic))| format!("<section><h2><span>{}</span>{}</h2><img src=\"data:image/jpeg;base64,{pic}\" alt=\"\"><time>{} min {:02} s in</time></section>", i + 1, safe(t), s / 60, s % 60)).collect();
    format!("<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>Playtest: {t}</title><style>{STYLE}</style><main><header><h1>{t}</h1><p>Playtest, {date}. {n} finding{s}.</p></header>{items}</main></html>", t = safe(&r.title), n = r.found.len(), s = if r.found.len() == 1 { "" } else { "s" })
}

/// Add a finding. Says how many there are and where the report is.
pub fn add(title: &str, text: &str, jpeg: &[u8]) -> Result<(usize, PathBuf), String> {
    let mut g = NOW.lock().unwrap();
    let date = crate::apps::today();
    if g.as_ref().is_none_or(|r| r.title != title || r.last.elapsed().as_secs() > 5400) {
        let dir = std::env::var_os("UPDRAFT_REPORTS").map(PathBuf::from).unwrap_or_else(|| config::home().join("playtests"));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let name = plain(title);
        let path = (1..).map(|n| dir.join(format!("{name}-{n}.html"))).find(|p| !p.exists()).unwrap();
        *g = Some(Report { title: title.to_string(), path, began: Instant::now(), last: Instant::now(), found: vec![] });
    }
    let r = g.as_mut().unwrap();
    r.last = Instant::now();
    r.found.push((r.began.elapsed().as_secs(), text.to_string(), base64::engine::general_purpose::STANDARD.encode(jpeg)));
    std::fs::write(&r.path, page(r, &date)).map_err(|e| e.to_string())?;
    Ok((r.found.len(), r.path.clone()))
}

/// `2: what it really is` puts a finding right, `2 gone` takes it out again. None when it is a new one.
pub fn change(text: &str) -> Option<Result<String, String>> {
    let digits = text.chars().take_while(|c| c.is_ascii_digit()).count();
    let (n, rest) = (text[..digits].parse::<usize>().ok()?, text[digits..].trim_start());
    let gone = ["gone", "wrong", "withdrawn"].contains(&rest.trim_end_matches('.'));
    let new = rest.strip_prefix(':').map(str::trim).filter(|t| !t.is_empty());
    if !gone && new.is_none() {
        return None;
    }
    let mut g = NOW.lock().unwrap();
    let Some(r) = g.as_mut().filter(|r| n >= 1 && n <= r.found.len()) else { return Some(Err(format!("there is no finding {n}"))) };
    match new {
        Some(t) => r.found[n - 1].1 = t.to_string(),
        None => drop(r.found.remove(n - 1)),
    }
    let left = r.found.iter().enumerate().map(|(i, f)| format!("{} {}", i + 1, clip(&f.1, 50))).collect::<Vec<_>>().join("; ");
    Some(std::fs::write(&r.path, page(r, &crate::apps::today())).map(|_| format!("the report now says: {left}")).map_err(|e| e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn findings_can_be_put_right() {
        let path = std::env::temp_dir().join("updraft-report-test.html");
        let found = |t: &str| (1, t.to_string(), String::new());
        *NOW.lock().unwrap() = Some(Report { title: "x".into(), path: path.clone(), began: Instant::now(), last: Instant::now(), found: vec![found("a"), found("b"), found("c")] });
        assert_eq!(change("2: really d"), Some(Ok("the report now says: 1 a; 2 really d; 3 c".into())));
        assert_eq!(change("1 gone"), Some(Ok("the report now says: 1 really d; 2 c".into())));
        assert!(change("7 gone").unwrap().is_err());
        assert_eq!((change("The jump sticks"), change("2 coins are missing")), (None, None));
        assert!(std::fs::read_to_string(&path).unwrap().contains("really d"));
        let _ = std::fs::remove_file(path);
        *NOW.lock().unwrap() = None;
    }

    #[test]
    fn a_report_page() {
        assert_eq!(plain("Terraria: Shut Up & Dig <3>"), "Terraria-Shut-Up-Dig-3");
        let r = Report { title: "A <b> & c".into(), path: "x".into(), began: Instant::now(), last: Instant::now(), found: vec![(75, "Falls <through>".into(), "AAAA".into())] };
        let p = page(&r, "Monday");
        assert!(p.contains("A &lt;b&gt; &amp; c") && p.contains("Falls &lt;through&gt;") && p.contains("1 min 15 s in") && p.contains("1 finding."));
    }
}
