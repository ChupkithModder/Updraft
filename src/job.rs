//! What has to survive when a long job moves on to a fresh conversation: the plan, facts to remember, what was
//! done last, and what the person said meanwhile.
use crate::util::*;
use std::collections::VecDeque;
use std::sync::Mutex;

#[derive(Default)]
struct Job {
    steps: Vec<(bool, String)>,
    facts: Vec<String>,
    did: VecDeque<String>,
    said: Vec<String>,
}

static JOB: Mutex<Job> = Mutex::new(Job { steps: vec![], facts: vec![], did: VecDeque::new(), said: vec![] });

/// A new job begins.
pub fn reset() {
    *JOB.lock().unwrap() = Job::default();
}

/// One step a line; "[x]" marks those that are done. Replaces the plan so far.
pub fn plan(text: &str) -> usize {
    let steps: Vec<(bool, String)> = text
        .lines()
        .filter_map(|l| {
            let l = l.trim().trim_start_matches(['-', '*', ' ']);
            let l = l.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start_matches(['.', ')', ' ']);
            let done = l.to_lowercase().starts_with("[x]");
            let l = if done { &l[3..] } else { l.strip_prefix("[ ]").unwrap_or(l) }.trim();
            (!l.is_empty()).then(|| (done, clip(l, 160)))
        })
        .take(40)
        .collect();
    let n = steps.len();
    JOB.lock().unwrap().steps = steps;
    n
}

pub fn tick(which: &[usize]) -> Result<(), String> {
    let mut j = JOB.lock().unwrap();
    let n = j.steps.len();
    for w in which {
        j.steps.get_mut(w.wrapping_sub(1)).ok_or(format!("the plan has {n} steps"))?.0 = true;
    }
    Ok(())
}

pub fn jot(fact: &str) {
    let mut j = JOB.lock().unwrap();
    if j.facts.len() < 40 && !j.facts.iter().any(|f| f == fact) {
        j.facts.push(clip(fact, 300));
    }
}

pub fn said(text: &str) {
    JOB.lock().unwrap().said.push(clip(text, 300));
}

pub fn did(script: &str, result: &str) {
    let mut j = JOB.lock().unwrap();
    let lines: Vec<&str> = script.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("say ") && !l.starts_with("tick ") && !l.starts_with("jot ")).collect();
    let line = format!("{} => {}", clip(&lines.join(" ; "), 240), clip(result, 200));
    j.did.push_back(line);
    if j.did.len() > 12 {
        j.did.pop_front();
    }
}

/// Finished and all steps, for a plan long enough to be worth showing.
pub fn progress() -> Option<(usize, usize)> {
    let j = JOB.lock().unwrap();
    (j.steps.len() >= 3).then(|| (j.steps.iter().filter(|s| s.0).count(), j.steps.len()))
}

pub fn open() -> Vec<String> {
    JOB.lock().unwrap().steps.iter().enumerate().filter(|(_, s)| !s.0).map(|(i, s)| format!("{} {}", i + 1, s.1)).collect()
}

/// Everything the next conversation needs to carry on.
pub fn brief() -> String {
    let j = JOB.lock().unwrap();
    let mut t = String::new();
    let mut part = |head: &str, v: Vec<String>| {
        if !v.is_empty() {
            t.push_str(&format!("\n{head}\n{}", v.join("\n")));
        }
    };
    part("Said since:", j.said.iter().map(|s| format!("- \"{s}\"")).collect());
    part("Your plan:", j.steps.iter().enumerate().map(|(i, (d, s))| format!("{} [{}] {s}", i + 1, if *d { "x" } else { " " })).collect());
    part("What you wanted to remember:", j.facts.iter().map(|f| format!("- {f}")).collect());
    part("What you did last, the latest at the end:", j.did.iter().map(|d| format!("- {d}")).collect());
    t
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_plan_and_what_is_left() {
        super::reset();
        assert_eq!(super::plan("1. [x] Open the shop\n2. Compare prices\n- [ ] Write the list\n\n"), 3);
        assert_eq!(super::progress(), Some((1, 3)));
        super::tick(&[2]).unwrap();
        assert!(super::tick(&[7]).is_err());
        assert_eq!(super::open(), vec!["3 Write the list"]);
        super::jot("The blue one costs 40");
        super::did("say Looking\nclick \"Blue\"\nwait change", "done 3/3 in 300ms");
        let b = super::brief();
        assert!(b.contains("2 [x] Compare prices") && b.contains("3 [ ] Write the list") && b.contains("- The blue one costs 40") && b.contains("- click \"Blue\" ; wait change => done 3/3 in 300ms"), "{b}");
        super::reset();
        assert_eq!(super::brief(), "");
    }
}
