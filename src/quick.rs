//! Requests so plain that asking Claude would only add a second of waiting: "open chrome", "new tab".
//! Anything that is not an exact, unambiguous match returns None and goes to Claude as usual.

/// What the PC looks like right now, as far as these commands care.
pub struct World<'a> {
    pub apps: &'a [String],
    pub browser_in_front: bool,
    pub browser_open: bool,
    /// What web addresses open in: "chrome", "edge".
    pub browser: &'a str,
}

#[derive(Debug, PartialEq, Clone)]
pub enum Step {
    /// Lines in the usual action language, sent to whatever is in front.
    Do(String),
    /// Same, with the browser brought forward first.
    Browser(String),
    /// Bring this app forward, or start it when it has no window.
    App(String),
    /// Bring this app forward only if it is already open.
    Switch(String),
    /// Main volume in percent.
    Volume(u32),
    Mute(bool),
    Clock,
    Today,
    /// To the next or previous video of a feed, this many times. Where there is no feed: scroll, unless a video was asked for.
    Flip { down: bool, times: usize, only: bool },
    /// One after the other.
    All(Vec<Step>),
}

impl Step {
    /// Leaves every window alone, so it can be done in the middle of another job.
    pub fn aside(&self) -> bool {
        match self {
            Step::Volume(_) | Step::Mute(_) | Step::Clock | Step::Today => true,
            Step::Do(s) => ["key volumeup", "key volumedown", "key nexttrack", "key prevtrack", "key playpause"].iter().any(|k| s.starts_with(k)),
            _ => false,
        }
    }
}

#[derive(Debug, PartialEq, Clone)]
pub struct Plan {
    pub step: Step,
    pub done: String,
}

const SITES: &[(&str, &str)] = &[
    ("youtube", "https://www.youtube.com"), ("gmail", "https://mail.google.com"), ("google", "https://www.google.com"), ("github", "https://github.com"),
    ("reddit", "https://www.reddit.com"), ("netflix", "https://www.netflix.com"), ("twitter", "https://x.com"), ("instagram", "https://www.instagram.com"),
    ("facebook", "https://www.facebook.com"), ("tiktok", "https://www.tiktok.com"), ("twitch", "https://www.twitch.tv"), ("amazon", "https://www.amazon.com"),
    ("wikipedia", "https://www.wikipedia.org"), ("chatgpt", "https://chatgpt.com"), ("google docs", "https://docs.google.com"), ("google drive", "https://drive.google.com"),
    ("chess.com", "https://www.chess.com"), ("chess com", "https://www.chess.com"), ("google classroom", "https://classroom.google.com"), ("spotify web", "https://open.spotify.com"),
    ("youtube music", "https://music.youtube.com"), ("outlook", "https://outlook.live.com/mail"), ("google translate", "https://translate.google.com"), ("google photos", "https://photos.google.com"),
    ("google maps", "https://www.google.com/maps"), ("google calendar", "https://calendar.google.com"), ("google sheets", "https://sheets.google.com"),
];

const ALIASES: &[(&str, &str)] = &[
    ("explorer", "file explorer"), ("files", "file explorer"), ("calc", "calculator"), ("vscode", "visual studio code"), ("vs code", "visual studio code"),
    ("unreal", "unreal engine"), ("roblox studio", "roblox studio"),
];

#[cfg(windows)]
const PLACES: &[(&str, &str, &str)] = &[
    ("settings", "ms-settings:", "Settings"), ("windows settings", "ms-settings:", "Settings"), ("bluetooth settings", "ms-settings:bluetooth", "Bluetooth settings"),
    ("display settings", "ms-settings:display", "display settings"), ("sound settings", "ms-settings:sound", "sound settings"),
    ("wifi settings", "ms-settings:network-wifi", "Wi-Fi settings"), ("wi-fi settings", "ms-settings:network-wifi", "Wi-Fi settings"),
    ("downloads", "shell:Downloads", "Downloads"), ("downloads folder", "shell:Downloads", "Downloads"), ("documents", "shell:Personal", "Documents"),
    ("documents folder", "shell:Personal", "Documents"), ("pictures", "shell:My Pictures", "Pictures"), ("pictures folder", "shell:My Pictures", "Pictures"),
    ("videos folder", "shell:My Video", "Videos"), ("music folder", "shell:My Music", "Music"), ("recycle bin", "shell:RecycleBinFolder", "Recycle Bin"),
];

#[cfg(not(windows))]
const PLACES: &[(&str, &str, &str)] = &[
    ("downloads", "~/Downloads", "Downloads"), ("downloads folder", "~/Downloads", "Downloads"), ("documents", "~/Documents", "Documents"),
    ("documents folder", "~/Documents", "Documents"), ("pictures", "~/Pictures", "Pictures"), ("pictures folder", "~/Pictures", "Pictures"),
    ("videos folder", "~/Videos", "Videos"), ("music folder", "~/Music", "Music"),
];

const TLDS: &[&str] = &["com", "org", "net", "io", "dev", "tv", "gg", "ai", "app", "co", "edu", "gov", "uk", "rs", "de", "eu", "me", "info", "xyz"];
const MAKERS: &[&str] = &["google", "microsoft", "adobe", "windows", "mozilla", "autodesk"];

fn strip<'a>(mut t: &'a str, front: &[&str], back: &[&str]) -> &'a str {
    loop {
        let was = t;
        for f in front {
            t = t.strip_prefix(f).unwrap_or(t).trim_start();
        }
        for b in back {
            t = t.strip_suffix(b).unwrap_or(t).trim_end();
        }
        if t == was {
            return t;
        }
    }
}

fn clean(text: &str) -> String {
    let t = text.to_lowercase().replace('’', "'").replace(". and ", " and ").replace(", and ", " and ");
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.trim_end_matches(['.', '!', '?', ' ']);
    strip(t, &["hey claude,", "hey claude ", "claude,", "claude ", "hey,", "hey ", "please ", "can you ", "could you ", "ok ", "okay ", "okay,", "alright ", "alright,", "all right,", "all right ", "now ", "just ", "um,", "um ", "uh,", "uh ", "so ", "go ahead and ", "i want you to ", "i need you to ", "quickly "], &[" please", ",", " for me", " real quick", " right now", " now"]).to_string()
}

fn site(x: &str) -> Option<(String, String)> {
    if let Some(s) = SITES.iter().find(|s| s.0 == x) {
        return Some((s.1.to_string(), title(x)));
    }
    let bare = x.strip_prefix("https://").or(x.strip_prefix("http://")).unwrap_or(x);
    let host = bare.split('/').next()?;
    let tld = host.rsplit_once('.')?.1;
    let ok = !x.contains(' ') && TLDS.contains(&tld) && host.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    ok.then(|| (format!("https://{bare}"), host.trim_start_matches("www.").to_string()))
}

fn title(x: &str) -> String {
    let mut c = x.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// The one installed app this name can mean, or None when it is unknown or could be several.
fn app(x: &str, apps: &[String]) -> Option<String> {
    let x = ALIASES.iter().find(|a| a.0 == x).map(|a| a.1).unwrap_or(x);
    let low: Vec<String> = apps.iter().map(|a| a.to_lowercase()).collect();
    let pick = |f: &dyn Fn(&str) -> bool| {
        let mut hit: Vec<usize> = (0..low.len()).filter(|i| f(&low[*i])).collect();
        hit.dedup_by_key(|i| low[*i].clone());
        (hit.len() == 1).then(|| apps[hit[0]].clone())
    };
    pick(&|n| n == x)
        .or_else(|| pick(&|n| made_by(n, x)))
        // "blender" for "Blender 5.2", as long as only one version is installed
        .or_else(|| pick(&|n| n.strip_prefix(x).and_then(|r| r.strip_prefix(' ')).is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()) && !r.contains(' '))))
}

/// Is `full` the name `short` with only its maker in front, like "google chrome" and "chrome"?
pub fn made_by(full: &str, short: &str) -> bool {
    MAKERS.iter().any(|m| full.strip_prefix(m).and_then(|r| r.strip_prefix(' ')) == Some(short))
}

/// "chrome", "google chrome", "my browser": the one web addresses open in anyway.
fn is_default(x: &str, w: &World) -> bool {
    let x = strip(x, &["up ", "the ", "my ", "google ", "microsoft ", "mozilla "], &[" browser"]);
    x == "browser" || (!x.is_empty() && x == w.browser)
}

/// "fifty", "50%", "50 percent"
fn percent(x: &str) -> Option<u32> {
    let x = strip(x, &["about "], &["%", " percent"]);
    let words = ["zero", "ten", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
    let n = match x {
        "max" | "maximum" | "full" | "a hundred" | "one hundred" => 100,
        "half" => 50,
        _ => words.iter().position(|w| *w == x).map(|i| i as u32 * 10).or_else(|| x.parse().ok())?,
    };
    (n <= 100).then_some(n)
}

/// Several plain requests in one breath: every part has to be plain, or Claude gets the whole thing.
fn several(t: &str, w: &World) -> Option<Plan> {
    let parts: Vec<&str> = t.split(" and then ").flat_map(|p| p.split(" and ")).flat_map(|p| p.split(" then ")).map(|p| p.trim().trim_matches(',').trim()).collect();
    if !(2..=3).contains(&parts.len()) || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let open = ["open up ", "open ", "launch ", "go to ", "start up "];
    // "open chrome and go to youtube" is one address.
    if let (Some(a), 2) = (open.iter().find_map(|o| parts[0].strip_prefix(o)), parts.len()) {
        if is_default(a, w) {
            let rest = parts[1];
            let near = strip(rest, &[], &[" on there", " there"]);
            if let Some(q) = ["search for ", "search up ", "look up ", "google "].iter().find_map(|s| near.strip_prefix(s)).filter(|q| !q.is_empty() && !q.contains(" on ")) {
                return Some(Plan { step: Step::Do(format!("open https://www.google.com/search?q={}", encode(q))), done: "Searched Google".into() });
            }
            let (u, n) = open.iter().find_map(|o| near.strip_prefix(o)).and_then(|x| site(strip(x, &["the "], &[" website"])))?;
            return Some(Plan { step: Step::Do(format!("open {u}")), done: format!("Opened {n}") });
        }
    }
    // Addresses open in the usual browser, so naming another one is more than this can do.
    let other = |p: &str| open.iter().find_map(|o| p.strip_prefix(o)).is_some_and(|x| ["chrome", "edge", "firefox", "brave", "opera", "vivaldi", "arc", "browser"].contains(&strip(x, &["up ", "the ", "my ", "google ", "microsoft ", "mozilla "], &[" browser"])));
    if parts.iter().any(|p| other(p)) && parts.iter().any(|p| open.iter().find_map(|o| p.strip_prefix(o)).is_some_and(|x| site(x).is_some())) {
        return None;
    }
    let (mut steps, mut names) = (vec![], vec![]);
    for (i, p) in parts.iter().enumerate() {
        // "open spotify and discord"
        let whole = if i > 0 && open.iter().all(|o| !p.starts_with(o)) && open.iter().any(|o| parts[0].starts_with(o)) { format!("open {p}") } else { p.to_string() };
        let q = single(&whole, w)?;
        names.push(q.done.strip_prefix("Opened ")?.to_string());
        steps.push(q.step);
    }
    Some(Plan { step: Step::All(steps), done: format!("Opened {}", names.join(" and ")) })
}

fn encode(q: &str) -> String {
    q.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else if b == b' ' { "+".into() } else { format!("%{b:02X}") }).collect()
}

pub fn plan(text: &str, w: &World) -> Option<Plan> {
    if text.contains('\n') || text.chars().count() > 90 {
        return None;
    }
    let t = clean(text);
    several(&t, w).or_else(|| single(&t, w))
}

fn single(t: &str, w: &World) -> Option<Plan> {
    let go = |step, done: &str| Some(Plan { step, done: done.to_string() });
    let keys = |k: &str| Step::Do(format!("key {k}"));

    // Tabs and pages, only when it is clear which browser is meant.
    let in_browser = strip(t, &[], &[" in chrome", " on chrome", " in my browser", " in the browser", " in edge"]);
    let named = in_browser != t;
    let tab = |k: &str, done: &str| (w.browser_open && !named || w.browser_in_front).then(|| Plan { step: Step::Browser(format!("key {k}")), done: done.to_string() });
    match in_browser {
        "new tab" | "a new tab" | "open new tab" | "open a new tab" | "open up a new tab" | "make a new tab" | "make new tab" | "create a new tab" => return tab("ctrl+t", "New tab"),
        "close tab" | "close the tab" | "close this tab" | "close the current tab" if w.browser_in_front => return tab("ctrl+w", "Tab closed"),
        "reopen tab" | "reopen closed tab" | "reopen the last tab" | "reopen the closed tab" => return tab("ctrl+shift+t", "Tab reopened"),
        "next tab" if w.browser_in_front => return tab("ctrl+tab", "Next tab"),
        "previous tab" | "last tab" if w.browser_in_front => return tab("ctrl+shift+tab", "Previous tab"),
        "refresh" | "reload" | "refresh the page" | "refresh this page" | "reload the page" | "reload this page" if w.browser_in_front => return tab("f5", "Reloaded"),
        "go back" | "back" | "go back a page" if w.browser_in_front => return tab("alt+left", "Went back"),
        "go forward" | "forward" if w.browser_in_front => return tab("alt+right", "Went forward"),
        _ => {}
    }
    match t {
        "minimize" | "minimize this" | "minimize window" | "minimize this window" | "minimize the window" => return go(Step::Do("window min".into()), "Minimized"),
        "maximize" | "maximize this" | "maximize window" | "maximize this window" | "maximize the window" => return go(Step::Do("window max".into()), "Maximized"),
        "close window" | "close this window" | "close the window" => return go(Step::Do("window close".into()), "Window closed"),
        "show desktop" | "show the desktop" | "show me the desktop" | "minimize everything" | "minimize all windows" => return go(keys(if cfg!(windows) { "win+d" } else { "ctrl+alt+d" }), "Desktop"),
        "volume up" | "turn up the volume" | "turn the volume up" | "turn it up" | "louder" => return go(keys("volumeup*5"), "Volume up"),
        "volume down" | "turn down the volume" | "turn the volume down" | "turn it down" | "quieter" => return go(keys("volumedown*5"), "Volume down"),
        "next song" | "next track" | "skip song" | "skip this song" | "skip the song" => return go(keys("nexttrack"), "Next song"),
        "previous song" | "previous track" => return go(keys("prevtrack"), "Previous song"),
        "pause the music" | "pause music" | "pause the song" | "pause my music" => return go(keys("playpause"), "Paused"),
        "resume the music" | "resume music" | "unpause the music" | "unpause music" | "resume the song" => return go(keys("playpause"), "Playing"),
        "mute" | "mute the sound" | "mute my pc" | "mute the pc" | "mute my computer" | "mute the volume" | "mute sound" => return go(Step::Mute(true), "Muted"),
        "unmute" | "unmute the sound" | "unmute my pc" | "unmute the pc" | "unmute my computer" | "unmute the volume" => return go(Step::Mute(false), "Sound on"),
        "next video" | "go to the next video" | "next short" | "next reel" | "next tiktok" | "skip this video" => return go(Step::Flip { down: true, times: 1, only: true }, "Next one"),
        "previous video" | "go to the previous video" | "last video" | "go back to the last video" | "go back up" | "back up" | "scroll back up" => return go(Step::Flip { down: false, times: 1, only: true }, "Back one"),
        "scroll down a bit" | "scroll down a little" => return go(Step::Do("scroll down 5".into()), "Scrolled down"),
        "scroll up" => return go(Step::Flip { down: false, times: 1, only: false }, "Scrolled up"),
        "scroll up a bit" | "scroll up a little" => return go(Step::Do("scroll up 5".into()), "Scrolled up"),
        "scroll to the top" | "go to the top" | "scroll all the way up" => return go(keys("ctrl+home"), "Top"),
        "scroll to the bottom" | "go to the bottom" | "scroll all the way down" => return go(keys("ctrl+end"), "Bottom"),
        "take a screenshot" | "screenshot" | "take a screenshot of my screen" | "take a screenshot of the screen" => return go(keys(if cfg!(windows) { "win+printscreen" } else { "printscreen" }), if cfg!(windows) { "Saved in Pictures, Screenshots" } else { "Screenshot" }),
        "what time is it" | "what's the time" | "whats the time" | "what is the time" | "tell me the time" => return go(Step::Clock, ""),
        "what day is it" | "what day is it today" | "what's the date" | "whats the date" | "what is the date" | "what's today's date" | "what is today's date" | "what's the date today" => return go(Step::Today, ""),
        _ => {}
    }
    // "Scroll." and, when it takes too long, "Scroll. Scroll."
    let said: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let times = said.iter().filter(|w| **w == "scroll").count();
    if (1..=4).contains(&times) && said[0] == "scroll" && said.iter().all(|w| *w == "scroll" || *w == "down") && said.len() <= times * 2 {
        return go(Step::Flip { down: true, times, only: false }, "Scrolled down");
    }
    if let Some(n) = ["set the volume to ", "set volume to ", "set my volume to ", "volume to ", "turn the volume to ", "turn the volume up to ", "turn the volume down to ", "turn volume to ", "put the volume at ", "change the volume to ", "volume at ", "volume "].iter().find_map(|p| t.strip_prefix(p)).and_then(percent) {
        return go(Step::Volume(n), &format!("Volume {n}%"));
    }

    // From here on the rest of the sentence is a name or a query. A second instruction inside it belongs to Claude.
    if t.contains(',') || t.contains(';') || t.contains(" then ") {
        return None;
    }
    let after = |ps: &[&str]| ps.iter().find_map(|p| t.strip_prefix(p)).map(str::trim).filter(|r| !r.is_empty());

    if !t.contains(" and ") {
        if let Some(q) = after(&["search google for ", "search the web for ", "google search for "]) {
            return go(Step::Do(format!("open https://www.google.com/search?q={}", encode(q))), "Searched Google");
        }
        if let Some(q) = after(&["search youtube for ", "search on youtube for ", "open youtube and search for "]).or_else(|| after(&["search for ", "search up ", "look up ", "search "]).and_then(|r| r.strip_suffix(" on youtube"))) {
            return go(Step::Do(format!("open https://www.youtube.com/results?search_query={}", encode(q))), "Searched YouTube");
        }
        if let Some(q) = after(&["search for ", "search up ", "look up ", "search "]).and_then(|r| r.strip_suffix(" on google")) {
            return go(Step::Do(format!("open https://www.google.com/search?q={}", encode(q))), "Searched Google");
        }
    }
    if let Some(x) = after(&["open up ", "open ", "launch ", "start up ", "start "]) {
        let x = strip(x, &["the ", "my ", "up "], &[" app", " application"]);
        if let Some(p) = PLACES.iter().find(|p| p.0 == x) {
            return go(Step::Do(format!("open {}", p.1)), &format!("Opened {}", p.2));
        }
        if let Some(a) = app(x, w.apps) {
            let done = format!("Opened {a}");
            return go(Step::App(a), &done);
        }
        if let Some((u, n)) = site(x).filter(|_| !t.starts_with("start")) {
            return go(Step::Do(format!("open {u}")), &format!("Opened {n}"));
        }
        return None;
    }
    if let Some(x) = after(&["go to ", "switch to ", "bring up ", "take me to "]) {
        let x = strip(x, &["the ", "my "], &[" app", " window"]);
        if let Some((u, n)) = site(x).filter(|_| t.starts_with("go to") || t.starts_with("take me")) {
            return go(Step::Do(format!("open {u}")), &format!("Opened {n}"));
        }
        if let Some(a) = app(x, w.apps) {
            // "Switch to" only makes sense for something that is open. The others do not say.
            return go(if t.starts_with("switch") { Step::Switch(a.clone()) } else { Step::App(a.clone()) }, &a);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(t: &str, front: bool) -> Option<Plan> {
        let apps: Vec<String> = ["Google Chrome", "Chrome Remote Desktop", "Notepad", "Calculator", "File Explorer", "Visual Studio Code", "Visual Studio 2026", "Spotify", "Discord", "Blender 5.2", "Unity 6000.7", "Unity 6000.5", "Unity Hub", "Microsoft Edge", "Word", "Salt and Sanctuary"].iter().map(|s| s.to_string()).collect();
        plan(t, &World { apps: &apps, browser_in_front: front, browser_open: true, browser: "chrome" })
    }
    fn step(t: &str) -> Option<Step> {
        at(t, true).map(|p| p.step)
    }

    #[test]
    fn plain_requests_are_instant() {
        let app = |s: &str| Some(Step::App(s.into()));
        assert_eq!(step("Open Chrome."), app("Google Chrome"));
        assert_eq!(step("can you please open up notepad for me?"), app("Notepad"));
        assert_eq!(step("launch the calculator app"), app("Calculator"));
        assert_eq!(step("open blender"), app("Blender 5.2"));
        assert_eq!(step("open vs code"), app("Visual Studio Code"));
        assert_eq!(step("open visual studio"), app("Visual Studio 2026"));
        assert_eq!(step("open salt and sanctuary"), app("Salt and Sanctuary"));
        assert_eq!(step("Make a new tab."), Some(Step::Browser("key ctrl+t".into())));
        assert_eq!(step("open youtube"), Some(Step::Do("open https://www.youtube.com".into())));
        assert_eq!(step("go to news.ycombinator.com"), Some(Step::Do("open https://news.ycombinator.com".into())));
        assert_eq!(step("search google for best c++ books"), Some(Step::Do("open https://www.google.com/search?q=best+c%2B%2B+books".into())));
        #[cfg(windows)]
        assert_eq!(step("open bluetooth settings"), Some(Step::Do("open ms-settings:bluetooth".into())));
        assert_eq!(step("switch to discord"), Some(Step::Switch("Discord".into())));
        assert_eq!(step("Go to Google Chrome."), app("Google Chrome"));
        assert_eq!(step("Okay, go to chess.com."), Some(Step::Do("open https://www.chess.com".into())));
        assert_eq!(step("look up lofi beats on youtube"), Some(Step::Do("open https://www.youtube.com/results?search_query=lofi+beats".into())));
        assert_eq!(step("Set the volume to 40%."), Some(Step::Volume(40)));
        assert_eq!(step("turn the volume down to twenty percent"), Some(Step::Volume(20)));
        assert_eq!(step("mute"), Some(Step::Mute(true)));
        assert_eq!(step("What time is it?"), Some(Step::Clock));
        let flip = |times, only| Some(Step::Flip { down: true, times, only });
        assert_eq!((step("scroll down"), step("Scroll."), step("Scroll. Scroll.")), (flip(1, false), flip(1, false), flip(2, false)));
        assert_eq!((step("next video"), step("Go back up.")), (flip(1, true), Some(Step::Flip { down: false, times: 1, only: true })));
        assert_eq!((step("scroll to the comments"), step("scroll, like scroll")), (None, None));
    }

    #[test]
    fn two_plain_requests_in_one_breath() {
        let open = |u: &str| Some(Step::Do(format!("open {u}")));
        assert_eq!(step("Open Chrome and go to YouTube."), open("https://www.youtube.com"));
        assert_eq!(step("Open Chrome. And go to chess.com."), open("https://www.chess.com"));
        assert_eq!(step("open google chrome and search for best pizza near me"), open("https://www.google.com/search?q=best+pizza+near+me"));
        assert_eq!(step("open spotify and discord"), Some(Step::All(vec![Step::App("Spotify".into()), Step::App("Discord".into())])));
        assert_eq!(step("open notepad and then open the calculator"), Some(Step::All(vec![Step::App("Notepad".into()), Step::App("Calculator".into())])));
        for t in ["open chrome and play some music", "open edge and go to youtube", "open notepad and type hello", "open spotify and play lofi", "open discord and message leah", "open chrome and search for flights on expedia", "open chrome and go to my email", "close this tab and open spotify", "salt and sanctuary"] {
            assert_eq!(step(t), None, "{t}");
        }
    }

    #[test]
    fn only_sound_and_clock_run_beside_a_job() {
        for (t, yes) in [("volume up", true), ("set volume to 30", true), ("next song", true), ("pause the music", true), ("what time is it", true), ("open spotify", false), ("new tab", false), ("scroll down", false), ("show desktop", false)] {
            assert_eq!(step(t).unwrap().aside(), yes, "{t}");
        }
    }

    #[test]
    fn everything_else_goes_to_claude() {
        for t in [
            "snake open up snake on Chrome and play it", "open notepad, type hello", "open unity", "open the first result",
            "open the red folder", "open it", "open", "start the game", "start a timer", "open my email", "close chrome", "undo", "go back to what you were doing", "delete the tab",
            "search for cats", "google docs", "what is a new tab", "open report.pdf", "open notes.txt", "go to the next page", "go to settings and turn on bluetooth", "open youtube then play lofi",
            "search google for cats and open the first one", "open spotify on my phone", "don't open chrome", "close window 2", "make a new tab group", "switch to dark mode",
        ] {
            assert_eq!(step(t), None, "{t}");
        }
    }

    #[test]
    fn tab_commands_need_a_browser() {
        for t in ["close this tab", "go back", "refresh"] {
            assert_eq!(at(t, false), None, "{t}");
        }
    }
}
