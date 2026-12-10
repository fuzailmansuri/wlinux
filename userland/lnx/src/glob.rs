/// Shell wildcard match of a whole `name` against `pattern`: `*`, `?`,
/// `[abc]`, `[a-z]`, `[!x]` / `[^x]`, and `\c` for a literal `c`.
/// (Leading-dot rules are left to the caller.)
pub fn fnmatch(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let (mut pi, mut ni) = (0, 0);
    // Where the last '*' was, and how much of `name` it has swallowed.
    let mut star: Option<(usize, usize)> = None;
    while ni < n.len() {
        let step = match p.get(pi) {
            Some('*') => {
                star = Some((pi, ni));
                pi += 1;
                continue;
            }
            Some('?') => Some(1),
            Some('[') => match class(&p, pi, n[ni]) {
                Some((true, next)) => Some(next - pi),
                Some((false, _)) => None,
                None => (n[ni] == '[').then_some(1),
            },
            Some('\\') if pi + 1 < p.len() => (p[pi + 1] == n[ni]).then_some(2),
            Some(&c) => (c == n[ni]).then_some(1),
            None => None,
        };
        match (step, star) {
            (Some(len), _) => {
                pi += len;
                ni += 1;
            }
            (None, Some((sp, sn))) => {
                pi = sp + 1;
                ni = sn + 1;
                star = Some((sp, sn + 1));
            }
            (None, None) => return false,
        }
    }
    p[pi.min(p.len())..].iter().all(|&c| c == '*')
}

/// Match `ch` against the bracket expression starting at `p[i] == '['`.
/// Returns (matched, index after ']'), or None if the bracket is unclosed.
fn class(p: &[char], i: usize, ch: char) -> Option<(bool, usize)> {
    let mut j = i + 1;
    let negate = matches!(p.get(j), Some('!' | '^'));
    if negate {
        j += 1;
    }
    let first = j;
    let mut hit = false;
    while j < p.len() {
        let mut c = p[j];
        if c == ']' && j > first {
            return Some((hit != negate, j + 1));
        }
        if c == '\\' && j + 1 < p.len() {
            j += 1;
            c = p[j];
        }
        if p.get(j + 1) == Some(&'-') && p.get(j + 2).is_some_and(|&e| e != ']') {
            let mut end = p[j + 2];
            j += 2;
            if end == '\\' && j + 1 < p.len() {
                j += 1;
                end = p[j];
            }
            hit |= c <= ch && ch <= end;
        } else {
            hit |= c == ch;
        }
        j += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::fnmatch;

    #[test]
    fn wildcards() {
        assert!(fnmatch("*.txt", "notes.txt"));
        assert!(!fnmatch("*.txt", "notes.txt.bak"));
        assert!(fnmatch("a?c", "abc"));
        assert!(!fnmatch("a?c", "ac"));
        assert!(fnmatch("*", ""));
        assert!(fnmatch("a*b*c", "aXXbYYbc"));
        assert!(!fnmatch("a*b*c", "aXXbYY"));
        assert!(fnmatch("**x", "abx"));
        assert!(fnmatch("", ""));
        assert!(!fnmatch("", "a"));
    }

    #[test]
    fn classes_and_escapes() {
        assert!(fnmatch("[a-c]x", "bx"));
        assert!(!fnmatch("[a-c]x", "dx"));
        assert!(fnmatch("[!a]x", "bx"));
        assert!(!fnmatch("[^a]x", "ax"));
        assert!(fnmatch("[]]", "]"));
        assert!(fnmatch("[a-]", "-"));
        assert!(fnmatch("[", "["));
        assert!(fnmatch("x[", "x["));
        assert!(fnmatch("\\*", "*"));
        assert!(!fnmatch("\\*", "a"));
        assert!(fnmatch("é?", "éé"));
    }
}
