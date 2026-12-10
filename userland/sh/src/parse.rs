//! Shell grammar: lists of and-or chains of pipelines of simple commands.
//!
//! ```text
//! script   := item ((';' | '&' | newline) item)*
//! item     := pipeline (('&&' | '||') pipeline)*        ('&' = run in background)
//! pipeline := ['!'] command ('|' command)*
//! command  := (NAME=word)* (word | redirection)*
//! redir    := [0-2](< | > | >> | >& | <&) word
//! ```
//! Words keep their quoting structure; expansion happens at run time.

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    /// Unquoted text (globbed at run time).
    Lit(String),
    /// Text from '...', "...", or a backslash escape (taken literally).
    Quoted(String),
    /// `$NAME`, `${NAME}`, `${NAME:-word}` (colon, word), `$?` ...
    Var { name: String, default: Option<(bool, Word)>, quoted: bool },
    /// `$(...)` or `` `...` ``: the inner source, parsed when run.
    Cmd { src: String, quoted: bool },
    /// `~` at the start of a word.
    Tilde,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Word(pub Vec<Part>);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RedirOp {
    In,
    Out,
    Append,
    /// `n>&m` / `n<&m`: the target word names the fd to copy.
    Dup,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Redir {
    pub fd: u32,
    pub op: RedirOp,
    pub target: Word,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Command {
    pub assigns: Vec<(String, Word)>,
    pub words: Vec<Word>,
    pub redirs: Vec<Redir>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pipeline {
    pub negate: bool,
    pub cmds: Vec<Command>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Connector {
    And,
    Or,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AndOr {
    pub first: Pipeline,
    pub rest: Vec<(Connector, Pipeline)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub and_or: AndOr,
    pub background: bool,
    /// The source text (for `jobs` and for running it in the background).
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Script {
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ParseError {
    /// More input could complete it (open quote, trailing `|`, ...).
    Incomplete,
    Syntax(String),
}

type Result<T> = std::result::Result<T, ParseError>;

pub fn parse(src: &str) -> Result<Script> {
    let mut p = Parser { s: src.chars().collect(), i: 0 };
    let script = p.script()?;
    Ok(script)
}

/// Is `s` a valid variable name?
pub fn is_name(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_') && c.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_meta(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | ';' | '&' | '|' | '<' | '>')
}

struct Parser {
    s: Vec<char>,
    i: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }

    fn peek_at(&self, k: usize) -> Option<char> {
        self.s.get(self.i + k).copied()
    }

    fn starts_with(&self, t: &str) -> bool {
        t.chars().enumerate().all(|(k, c)| self.peek_at(k) == Some(c))
    }

    /// Spaces, tabs and backslash-newline continuations.
    fn skip_blank(&mut self) {
        loop {
            match self.peek() {
                Some(' ' | '\t') => self.i += 1,
                Some('\\') if self.peek_at(1) == Some('\n') => self.i += 2,
                _ => return,
            }
        }
    }

    fn skip_comment(&mut self) {
        if self.peek() == Some('#') {
            while self.peek().is_some_and(|c| c != '\n') {
                self.i += 1;
            }
        }
    }

    fn skip_blank_lines(&mut self) {
        loop {
            self.skip_blank();
            self.skip_comment();
            if self.peek() == Some('\n') {
                self.i += 1;
            } else {
                return;
            }
        }
    }

    fn unexpected(&self) -> ParseError {
        match self.peek() {
            None => ParseError::Incomplete,
            Some('\n') => ParseError::Syntax("unexpected end of line".into()),
            Some(c) => {
                let tok: String = self.s[self.i..].iter().take_while(|&&c| "&|;<>".contains(c)).take(2).collect();
                ParseError::Syntax(format!("unexpected `{}'", if tok.is_empty() { c.to_string() } else { tok }))
            }
        }
    }

    fn script(&mut self) -> Result<Script> {
        let mut items = Vec::new();
        loop {
            self.skip_blank_lines();
            if self.peek().is_none() {
                return Ok(Script { items });
            }
            let start = self.i;
            let and_or = self.and_or()?;
            let text: String = self.s[start..self.i].iter().collect::<String>().trim_end().to_string();
            self.skip_blank();
            self.skip_comment();
            let background = match self.peek() {
                Some(';') | Some('\n') => {
                    self.i += 1;
                    false
                }
                Some('&') => {
                    self.i += 1;
                    true
                }
                None => false,
                Some(_) => return Err(self.unexpected()),
            };
            items.push(Item { and_or, background, text });
        }
    }

    fn and_or(&mut self) -> Result<AndOr> {
        let first = self.pipeline()?;
        let mut rest = Vec::new();
        loop {
            self.skip_blank();
            let conn = if self.starts_with("&&") {
                Connector::And
            } else if self.starts_with("||") {
                Connector::Or
            } else {
                return Ok(AndOr { first, rest });
            };
            self.i += 2;
            self.skip_blank_lines();
            rest.push((conn, self.pipeline()?));
        }
    }

    fn pipeline(&mut self) -> Result<Pipeline> {
        self.skip_blank();
        let negate = self.peek() == Some('!') && matches!(self.peek_at(1), Some(' ' | '\t'));
        if negate {
            self.i += 1;
        }
        let mut cmds = vec![self.command()?];
        loop {
            self.skip_blank();
            if self.peek() == Some('|') && self.peek_at(1) != Some('|') {
                self.i += 1;
                self.skip_blank_lines();
                cmds.push(self.command()?);
            } else {
                return Ok(Pipeline { negate, cmds });
            }
        }
    }

    fn command(&mut self) -> Result<Command> {
        let mut cmd = Command::default();
        loop {
            self.skip_blank();
            let Some(c) = self.peek() else { break };
            match c {
                '\n' | ';' | '&' | '|' => break,
                '#' => {
                    self.skip_comment();
                    break;
                }
                '<' | '>' => {
                    let r = self.redir(None)?;
                    cmd.redirs.push(r);
                }
                _ => {
                    // An io number: digits right before < or >.
                    let digits = self.s[self.i..].iter().take_while(|c| c.is_ascii_digit()).count();
                    if digits > 0 && matches!(self.peek_at(digits), Some('<' | '>')) {
                        let n: String = self.s[self.i..self.i + digits].iter().collect();
                        self.i += digits;
                        let fd = n.parse().map_err(|_| ParseError::Syntax(format!("bad fd {n}")))?;
                        let r = self.redir(Some(fd))?;
                        cmd.redirs.push(r);
                        continue;
                    }
                    let w = self.word()?;
                    match (cmd.words.is_empty(), assignment(&w)) {
                        (true, Some(a)) => cmd.assigns.push(a),
                        _ => cmd.words.push(w),
                    }
                }
            }
        }
        if cmd.assigns.is_empty() && cmd.words.is_empty() && cmd.redirs.is_empty() {
            return Err(self.unexpected());
        }
        Ok(cmd)
    }

    fn redir(&mut self, fd: Option<u32>) -> Result<Redir> {
        let (op, len, default_fd) = if self.starts_with(">>") {
            (RedirOp::Append, 2, 1)
        } else if self.starts_with(">&") {
            (RedirOp::Dup, 2, 1)
        } else if self.starts_with("<&") {
            (RedirOp::Dup, 2, 0)
        } else if self.starts_with("<<") {
            return Err(ParseError::Syntax("here-documents (<<) are not supported".into()));
        } else if self.starts_with(">|") {
            (RedirOp::Out, 2, 1)
        } else if self.peek() == Some('>') {
            (RedirOp::Out, 1, 1)
        } else {
            (RedirOp::In, 1, 0)
        };
        self.i += len;
        self.skip_blank();
        match self.peek() {
            Some(c) if !is_meta(c) => {}
            _ => return Err(self.unexpected()),
        }
        let target = self.word()?;
        Ok(Redir { fd: fd.unwrap_or(default_fd), op, target })
    }

    /// One word, up to an unquoted metacharacter.
    fn word(&mut self) -> Result<Word> {
        let start = self.i;
        let mut parts = Vec::new();
        let mut lit = String::new();
        while let Some(c) = self.peek() {
            if is_meta(c) {
                break;
            }
            if c == '~' && self.i == start && matches!(self.peek_at(1), None | Some('/')) || (c == '~' && self.i == start && self.peek_at(1).is_some_and(is_meta)) {
                self.i += 1;
                parts.push(Part::Tilde);
                continue;
            }
            self.part(c, &mut parts, &mut lit, false)?;
        }
        flush(&mut lit, &mut parts, false);
        Ok(Word(parts))
    }

    /// Parse one piece of a word starting at `c`: quotes, escapes, `$`,
    /// backticks, or a plain char (added to `lit`).
    fn part(&mut self, c: char, parts: &mut Vec<Part>, lit: &mut String, in_dq: bool) -> Result<()> {
        match c {
            '\'' if !in_dq => {
                flush(lit, parts, in_dq);
                self.i += 1;
                let start = self.i;
                while self.peek() != Some('\'') {
                    if self.peek().is_none() {
                        return Err(ParseError::Incomplete);
                    }
                    self.i += 1;
                }
                parts.push(Part::Quoted(self.s[start..self.i].iter().collect()));
                self.i += 1;
            }
            '"' if !in_dq => {
                flush(lit, parts, in_dq);
                self.i += 1;
                self.dquote(parts)?;
            }
            '\\' => {
                self.i += 1;
                match self.peek() {
                    None => return Err(ParseError::Incomplete),
                    Some('\n') => self.i += 1,
                    Some(n) if in_dq && !matches!(n, '$' | '`' | '"' | '\\') => lit.push('\\'),
                    Some(n) => {
                        flush(lit, parts, in_dq);
                        parts.push(Part::Quoted(n.to_string()));
                        self.i += 1;
                    }
                }
            }
            '$' => {
                flush(lit, parts, in_dq);
                match self.dollar(in_dq)? {
                    Some(p) => parts.push(p),
                    None => lit.push('$'),
                }
            }
            '`' => {
                flush(lit, parts, in_dq);
                self.i += 1;
                let mut src = String::new();
                loop {
                    match self.peek() {
                        None => return Err(ParseError::Incomplete),
                        Some('`') => break,
                        Some('\\') if matches!(self.peek_at(1), Some('`' | '\\' | '$')) => {
                            src.push(self.s[self.i + 1]);
                            self.i += 2;
                        }
                        Some(ch) => {
                            src.push(ch);
                            self.i += 1;
                        }
                    }
                }
                self.i += 1;
                parts.push(Part::Cmd { src, quoted: in_dq });
            }
            _ => {
                lit.push(c);
                self.i += 1;
            }
        }
        Ok(())
    }

    /// The inside of "...", after the opening quote.
    fn dquote(&mut self, parts: &mut Vec<Part>) -> Result<()> {
        let mut lit = String::new();
        // An empty "" still makes a (quoted, empty) word.
        parts.push(Part::Quoted(String::new()));
        loop {
            match self.peek() {
                None => return Err(ParseError::Incomplete),
                Some('"') => {
                    self.i += 1;
                    flush(&mut lit, parts, true);
                    return Ok(());
                }
                Some(c) => self.part(c, parts, &mut lit, true)?,
            }
        }
    }

    /// After `$`. Returns None for a lone `$` (a literal dollar).
    fn dollar(&mut self, quoted: bool) -> Result<Option<Part>> {
        self.i += 1;
        let Some(c) = self.peek() else { return Ok(None) };
        if c == '(' {
            if self.peek_at(1) == Some('(') {
                return Err(ParseError::Syntax("$((...)) arithmetic is not supported".into()));
            }
            self.i += 1;
            let src = self.balanced()?;
            return Ok(Some(Part::Cmd { src, quoted }));
        }
        if c == '{' {
            self.i += 1;
            let start = self.i;
            if self.peek().is_some_and(|c| "?$#@*!".contains(c) || c.is_ascii_digit()) {
                self.i += 1;
            } else {
                while self.peek().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                    self.i += 1;
                }
            }
            let name: String = self.s[start..self.i].iter().collect();
            if name.is_empty() {
                return Err(if self.peek().is_none() { ParseError::Incomplete } else { bad_subst() });
            }
            let default = match self.peek() {
                None => return Err(ParseError::Incomplete),
                Some('}') => None,
                Some(':') if self.peek_at(1) == Some('-') => {
                    self.i += 2;
                    Some((true, self.until_brace(quoted)?))
                }
                Some('-') => {
                    self.i += 1;
                    Some((false, self.until_brace(quoted)?))
                }
                Some(_) => return Err(bad_subst()),
            };
            self.i += 1; // '}'
            return Ok(Some(Part::Var { name, default, quoted }));
        }
        let name = if "?$#@*!".contains(c) || c.is_ascii_digit() {
            self.i += 1;
            c.to_string()
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = self.i;
            while self.peek().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                self.i += 1;
            }
            self.s[start..self.i].iter().collect()
        } else {
            return Ok(None);
        };
        Ok(Some(Part::Var { name, default: None, quoted }))
    }

    /// A `${NAME:-word}` default word, up to (not including) the closing brace.
    fn until_brace(&mut self, quoted: bool) -> Result<Word> {
        let mut parts = Vec::new();
        let mut lit = String::new();
        loop {
            match self.peek() {
                None => return Err(ParseError::Incomplete),
                Some('}') => break,
                Some(c) => self.part(c, &mut parts, &mut lit, quoted)?,
            }
        }
        flush(&mut lit, &mut parts, quoted);
        Ok(Word(parts))
    }

    /// The text of `$(...)` after the `(`, honouring quotes and nesting.
    fn balanced(&mut self) -> Result<String> {
        let start = self.i;
        let mut depth = 0;
        loop {
            match self.peek() {
                None => return Err(ParseError::Incomplete),
                Some('(') => depth += 1,
                Some(')') if depth == 0 => break,
                Some(')') => depth -= 1,
                Some('\\') => self.i += 1,
                Some(q @ ('\'' | '"')) => {
                    self.i += 1;
                    while self.peek() != Some(q) {
                        match self.peek() {
                            None => return Err(ParseError::Incomplete),
                            Some('\\') if q == '"' => self.i += 2,
                            _ => self.i += 1,
                        }
                    }
                }
                _ => {}
            }
            self.i += 1;
        }
        let src = self.s[start..self.i.min(self.s.len())].iter().collect();
        self.i += 1;
        Ok(src)
    }
}

fn bad_subst() -> ParseError {
    ParseError::Syntax("bad substitution (supported: ${NAME}, ${NAME:-word}, ${NAME-word})".into())
}

fn flush(lit: &mut String, parts: &mut Vec<Part>, quoted: bool) {
    if !lit.is_empty() {
        let s = std::mem::take(lit);
        parts.push(if quoted { Part::Quoted(s) } else { Part::Lit(s) });
    }
}

/// `NAME=value` as a leading word of a command.
fn assignment(w: &Word) -> Option<(String, Word)> {
    let Some(Part::Lit(first)) = w.0.first() else { return None };
    let (name, rest) = first.split_once('=')?;
    if !is_name(name) {
        return None;
    }
    let mut parts = Vec::new();
    if !rest.is_empty() {
        parts.push(Part::Lit(rest.to_string()));
    }
    parts.extend(w.0[1..].iter().cloned());
    Some((name.to_string(), Word(parts)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(s: &str) -> Word {
        Word(vec![Part::Lit(s.into())])
    }

    fn one(src: &str) -> Command {
        let s = parse(src).unwrap();
        assert_eq!(s.items.len(), 1);
        assert!(s.items[0].and_or.rest.is_empty());
        assert_eq!(s.items[0].and_or.first.cmds.len(), 1);
        s.items[0].and_or.first.cmds[0].clone()
    }

    #[test]
    fn simple_words() {
        let c = one("  ls -l   /tmp  ");
        assert_eq!(c.words, vec![lit("ls"), lit("-l"), lit("/tmp")]);
        let c = one("echo 'a b' \"c $X\" d\\ e");
        assert_eq!(c.words[1], Word(vec![Part::Quoted("a b".into())]));
        assert_eq!(
            c.words[2],
            Word(vec![
                Part::Quoted("".into()),
                Part::Quoted("c ".into()),
                Part::Var { name: "X".into(), default: None, quoted: true }
            ])
        );
        assert_eq!(c.words[3], Word(vec![Part::Lit("d".into()), Part::Quoted(" ".into()), Part::Lit("e".into())]));
    }

    #[test]
    fn lists_and_pipelines() {
        let s = parse("a | b | c && d || e; f &\ng").unwrap();
        assert_eq!(s.items.len(), 3);
        assert_eq!(s.items[0].and_or.first.cmds.len(), 3);
        assert_eq!(s.items[0].and_or.rest.len(), 2);
        assert_eq!(s.items[0].and_or.rest[1].0, Connector::Or);
        assert_eq!(s.items[0].text, "a | b | c && d || e");
        assert!(s.items[1].background);
        assert_eq!(s.items[1].text, "f");
        assert!(!s.items[2].background);
        let s = parse("! false").unwrap();
        assert!(s.items[0].and_or.first.negate);
    }

    #[test]
    fn redirections() {
        let c = one("cmd <in >out 2>>err 2>&1 >| x");
        assert_eq!(c.words, vec![lit("cmd")]);
        let ops: Vec<(u32, RedirOp)> = c.redirs.iter().map(|r| (r.fd, r.op)).collect();
        assert_eq!(
            ops,
            vec![(0, RedirOp::In), (1, RedirOp::Out), (2, RedirOp::Append), (2, RedirOp::Dup), (1, RedirOp::Out)]
        );
        assert_eq!(c.redirs[3].target, lit("1"));
        // A digit not touching > is an ordinary word.
        let c = one("echo 2 > f");
        assert_eq!(c.words, vec![lit("echo"), lit("2")]);
        assert!(matches!(parse("cat <<EOF"), Err(ParseError::Syntax(_))));
        assert!(matches!(parse("cat >"), Err(ParseError::Incomplete)));
        assert!(matches!(parse("cat > ;"), Err(ParseError::Syntax(_))));
    }

    #[test]
    fn assignments() {
        let c = one("A=1 B= C=x$Y cmd D=2");
        assert_eq!(c.assigns.len(), 3);
        assert_eq!(c.assigns[0], ("A".into(), lit("1")));
        assert_eq!(c.assigns[1], ("B".into(), Word(vec![])));
        assert_eq!(c.assigns[2].1 .0[1], Part::Var { name: "Y".into(), default: None, quoted: false });
        assert_eq!(c.words, vec![lit("cmd"), lit("D=2")]);
        assert!(!is_name("1A") && is_name("_a1") && !is_name(""));
    }

    #[test]
    fn expansions_parse() {
        let c = one("echo $? $$ ${HOME} ${X:-a b} $(ls -l | wc) `pwd` ~/x ~ a~ $");
        let w = &c.words;
        assert_eq!(w[1], Word(vec![Part::Var { name: "?".into(), default: None, quoted: false }]));
        assert_eq!(w[3], Word(vec![Part::Var { name: "HOME".into(), default: None, quoted: false }]));
        assert_eq!(
            w[4],
            Word(vec![Part::Var { name: "X".into(), default: Some((true, lit("a b"))), quoted: false }])
        );
        assert_eq!(w[5], Word(vec![Part::Cmd { src: "ls -l | wc".into(), quoted: false }]));
        assert_eq!(w[6], Word(vec![Part::Cmd { src: "pwd".into(), quoted: false }]));
        assert_eq!(w[7], Word(vec![Part::Tilde, Part::Lit("/x".into())]));
        assert_eq!(w[8], Word(vec![Part::Tilde]));
        assert_eq!(w[9], lit("a~"));
        assert_eq!(w[10], lit("$"));
        let c = one("echo $(echo \")\" $(date))");
        assert_eq!(c.words[1], Word(vec![Part::Cmd { src: "echo \")\" $(date)".into(), quoted: false }]));
    }

    #[test]
    fn incomplete_and_errors() {
        for src in ["echo 'abc", "echo \"abc", "ls |", "a &&", "b ||\n", "echo $(ls", "echo `ls", "echo \\", "echo ${X"] {
            assert_eq!(parse(src), Err(ParseError::Incomplete), "{src}");
        }
        for src in ["| ls", "ls ;; ls", "a && && b", "echo $((1+2))", "echo ${X%y}"] {
            assert!(matches!(parse(src), Err(ParseError::Syntax(_))), "{src}");
        }
        assert_eq!(parse("ls |\n wc").unwrap().items[0].and_or.first.cmds.len(), 2);
        assert_eq!(parse("echo a\\\nb").unwrap().items[0].and_or.first.cmds[0].words[1], lit("ab"));
    }

    #[test]
    fn comments_and_blank_lines() {
        let s = parse("# hi\n\n  ls # list\n\necho '#not' a#b\n").unwrap();
        assert_eq!(s.items.len(), 2);
        assert_eq!(s.items[0].and_or.first.cmds[0].words, vec![lit("ls")]);
        assert_eq!(s.items[1].and_or.first.cmds[0].words[2], lit("a#b"));
        assert_eq!(parse("").unwrap(), Script::default());
    }
}
