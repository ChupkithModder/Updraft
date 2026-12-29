//! What went wrong once and how to get it right, kept in lessons.md so it survives restarts.
//! One line per lesson: `- [chess.com] The green Play button starts the game.` The person can edit the file.
use crate::config;
use crate::util::*;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Mutex;

const MOST: usize = 120;
/// Lessons for these places are not about one app or site and are always sent along.
const ALWAYS: &[&str] = &["always", "general", "user", "anywhere"];

#[derive(Clone, Debug, PartialEq)]
pub struct Lesson {
    pub place: String,
    pub text: String,
}

fn file() -> PathBuf {
    // Tests keep theirs somewhere else.
    std::env::var_os("UPDRAFT_LESSONS").map(PathBuf::from).unwrap_or_else(|| config::home().join("lessons.md"))
}

/// Only one writer at a time.
static LOCK: Mutex<()> = Mutex::new(());

fn read(t: &str) -> Vec<Lesson> {
    t.lines()
        .filter_map(|l| {
            let (p, x) = l.trim().strip_prefix("- [")?.split_once(']')?;
            let x = x.trim();
            (!x.is_empty()).then(|| Lesson { place: p.trim().to_lowercase(), text: x.to_string() })
        })
        .collect()
}

pub fn all() -> Vec<Lesson> {
    std::fs::read_to_string(file()).map(|t| read(&t)).unwrap_or_default()
}

fn write(v: &[Lesson]) -> bool {
    let mut t = String::from("# What Updraft has learned\n\nEach line is sent to Claude when that app or site is on screen. Edit or delete freely.\n\n");
    for l in v {
        t.push_str(&format!("- [{}] {}\n", l.place, l.text));
    }
    // Written next to it first, so a crash cannot leave half a file.
    let tmp = file().with_extension("tmp");
    std::fs::write(&tmp, t).and_then(|_| std::fs::rename(&tmp, file())).is_ok()
}

fn words(t: &str) -> Vec<String> {
    let mut v: Vec<String> = t.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 2 && !matches!(*w, "the" | "and" | "for" | "with" | "that" | "this" | "not")).map(str::to_string).collect();
    v.sort();
    v.dedup();
    v
}

/// Do these two say the same thing? Then the newer one replaces the older.
fn alike(a: &str, b: &str) -> bool {
    let (a, b) = (words(a), words(b));
    let same = a.iter().filter(|w| b.contains(w)).count();
    same > 0 && same * 100 >= a.len().min(b.len()) * 60
}

fn put(v: &mut Vec<Lesson>, place: &str, text: &str) -> bool {
    let place = place.trim().trim_matches(['"', '[', ']']).to_lowercase();
    let text = clip(text.trim(), 260);
    // A password or key has no business in a plain file.
    let low = text.to_lowercase();
    if place.is_empty() || text.is_empty() || ["password", "passcode", "api key", "card number"].iter().any(|w| low.contains(w)) {
        return false;
    }
    v.retain(|l| !(l.place == place && alike(&l.text, &text)));
    v.push(Lesson { place, text });
    if v.len() > MOST {
        v.remove(0);
    }
    true
}

pub fn learn(place: &str, text: &str) -> bool {
    let _g = LOCK.lock();
    let mut v = all();
    let ok = put(&mut v, place, text) && write(&v);
    log(format!("lesson for {}: {}", clip(place, 40), if ok { clip(text, 120) } else { "not kept".into() }));
    if ok {
        // Whoever wrote it knows it already.
        told(&v[v.len() - 1..]);
    }
    ok
}

/// Drops the lessons that match these words; says how many.
pub fn forget(about: &str) -> usize {
    let _g = LOCK.lock();
    let mut v = all();
    let n = v.len();
    let want = words(about);
    v.retain(|l| want.is_empty() || !want.iter().all(|w| l.place.contains(w.as_str()) || words(&l.text).contains(w)));
    let gone = n - v.len();
    if gone > 0 {
        write(&v);
    }
    gone
}

fn fits(l: &Lesson, screen: &str) -> bool {
    // Somebody asking for chess means chess.com.
    let bare = |p: &'_ str| p.rsplit_once('.').map(|x| x.0.to_string()).filter(|b| b.len() > 3 && !b.contains('.'));
    let names: Vec<String> = l.place.split(['/', ',']).map(str::trim).filter(|p| p.len() > 1).flat_map(|p| [Some(p.to_string()), bare(p)]).flatten().collect();
    names.iter().map(String::as_str).any(|p| {
        // Whole words only: "word" is not in "password".
        screen.match_indices(p).any(|(i, _)| {
            let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
            edge(screen[..i].chars().last()) && edge(screen[i + p.len()..].chars().next())
        })
    })
}

/// Lessons for what is on screen now.
pub fn here(screen: &str) -> Vec<Lesson> {
    let low = screen.to_lowercase();
    all().into_iter().filter(|l| fits(l, &low)).collect()
}

pub fn always() -> Vec<Lesson> {
    all().into_iter().filter(|l| ALWAYS.contains(&l.place.as_str())).collect()
}

/// Lessons this conversation has already been given.
static SENT: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn told(v: &[Lesson]) {
    if let Ok(mut s) = SENT.lock() {
        s.get_or_insert_default().extend(v.iter().map(|l| l.text.clone()));
    }
}

/// A new conversation knows nothing yet.
pub fn reset() {
    if let Ok(mut s) = SENT.lock() {
        *s = None;
    }
}

/// The lessons for this place as a few lines for Claude. With `once`, only those it has not been given yet.
pub fn brief(place: &str, once: bool) -> Option<String> {
    let mut v = here(place);
    if once {
        v.extend(always());
        let s = SENT.lock().ok()?;
        v.retain(|l| !s.as_ref().is_some_and(|s| s.contains(&l.text)));
    }
    if v.is_empty() {
        return None;
    }
    if once {
        told(&v);
    }
    Some(format!("Your own notes from earlier times, use them now:\n{}", v.iter().map(|l| format!("- {}: {}", l.place, l.text)).collect::<Vec<_>>().join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_replaces_older_and_places_match_whole_words() {
        let mut v = vec![];
        assert!(put(&mut v, "Chess.com", "Click the green Play button on the right to start a bot game."));
        assert!(put(&mut v, "chess.com", "To start a bot game click the green Play button bottom right, not the sidebar one."));
        assert!(put(&mut v, "chess.com", "Bots are sorted by rating; Nelson is 1300."));
        assert!(put(&mut v, "word", "Ctrl+Shift+S does nothing here."));
        assert!(!put(&mut v, "gmail", "The password is hunter2"));
        assert_eq!(v.len(), 3, "{v:?}");
        assert!(v[0].text.contains("sidebar"));
        assert!(fits(&v[0], "front window: \"play chess online - chess.com - google chrome\""));
        assert!(fits(&v[0], "play chess against a bot"));
        assert!(!fits(&v[0], "move the chessboard photo"));
        assert!(!fits(&v[2], "enter your password"));
        assert!(fits(&v[2], "letter.docx - word"));
        assert_eq!(read("# x\n\n- [a] b\n- [c]\nnope\n- [d e] f [g] h"), vec![Lesson { place: "a".into(), text: "b".into() }, Lesson { place: "d e".into(), text: "f [g] h".into() }]);
    }
}
