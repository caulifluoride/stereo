//! Searches: plain words, or Quod Libet's query language for more than words can say.
//!
//! - `beatles help` finds songs with every word somewhere in their names.
//! - `artist = beatles` looks in one tag, `artist, composer = lennon` in several, and
//!   `genre != jazz` leaves out. `"Help!"` in quotes is the whole value; `/^the /` is a regular
//!   expression. A `c` after either minds case, and a `d` ignores accents.
//! - `#(rating >= 4)`, `#(added < 2 weeks)`, `#(2:00 < length < 3:00)`, `#(plays > skips * 2)`
//!   and `#(added > 2026-01-31)` compare numbers, times and dates.
//! - `&(a, b)` is both, `|(a, b)` either, `!a` not.
//! - `@(saved: Name)` is the songs in a smart playlist, `@(missing: genre)` those without a tag.
//!
//! What doesn't read as a query is taken as words, so typing one never empties the list for
//! want of a bracket; [`Search::hint`] says what's wrong with one that was meant.

use regex::{Regex, RegexBuilder};

use crate::library::Track;
use crate::tags::{Ctx, NumTag, Tag, fold, strip_accents};

/// The tags plain words are looked for in.
const WORDS_IN: [Tag; 6] = [Tag::Title, Tag::Artist, Tag::Album, Tag::AlbumArtist, Tag::Genre, Tag::Composer];

/// How deep brackets and `!`s may nest, so a pasted mess can't run the stack out.
const DEEPEST: usize = 100;

#[derive(Debug, Clone)]
pub enum Node {
    All(Vec<Node>),
    Any(Vec<Node>),
    Not(Box<Node>),
    Tags(Vec<Tag>, Value),
    /// A chain of comparisons: `1 < track <= 5`.
    Compare(Vec<(Expr, Cmp, Expr)>),
    Saved(String),
    Missing(Tag),
}

#[derive(Debug, Clone)]
pub enum Value {
    /// Somewhere in the value; folded.
    Contains(String),
    Regex { re: Regex, accents: bool },
    All(Vec<Value>),
    Any(Vec<Value>),
    Not(Box<Value>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cmp {
    Less,
    LessEq,
    More,
    MoreEq,
    Eq,
    NotEq,
}

#[derive(Debug, Clone)]
pub enum Expr {
    Number(f64),
    /// A moment, in Unix seconds.
    Moment(f64),
    Now,
    Tag(NumTag),
    Neg(Box<Expr>),
    Op(Box<Expr>, char, Box<Expr>),
}

impl Value {
    fn matches(&self, values: &[&str]) -> bool {
        // A song without the tag has it empty, so `genre = ""` finds those.
        let values = if values.is_empty() { &[""][..] } else { values };
        match self {
            Value::Contains(w) => values.iter().any(|v| fold(v).contains(w.as_str())),
            Value::Regex { re, accents: true } => values.iter().any(|v| re.is_match(v)),
            Value::Regex { re, accents: false } => values.iter().any(|v| re.is_match(&strip_accents(v))),
            Value::All(vs) => vs.iter().all(|v| v.matches(values)),
            Value::Any(vs) => vs.iter().any(|v| v.matches(values)),
            Value::Not(v) => !v.matches(values),
        }
    }
}

impl Expr {
    /// Whether it's a point in time, so moments beside it compare as dates rather than ages.
    fn dated(&self) -> bool {
        match self {
            Expr::Moment(_) | Expr::Now => true,
            Expr::Number(_) | Expr::Tag(_) => false,
            Expr::Neg(e) => e.dated(),
            Expr::Op(a, _, b) => a.dated() || b.dated(),
        }
    }

    fn value(&self, t: &Track, now: f64, dated: bool) -> Option<f64> {
        Some(match self {
            Expr::Number(n) | Expr::Moment(n) => *n,
            Expr::Now => now,
            Expr::Tag(tag) => {
                let v = tag.value(t)?;
                match (tag.is_time(), dated) {
                    // What never happened was forever ago.
                    (true, false) if v == 0.0 => f64::INFINITY,
                    (true, false) => now - v,
                    _ => v,
                }
            }
            Expr::Neg(e) => -e.value(t, now, dated)?,
            Expr::Op(a, op, b) => {
                let (a, b) = (a.value(t, now, dated)?, b.value(t, now, dated)?);
                match op {
                    '+' => a + b,
                    '-' => a - b,
                    '*' => a * b,
                    _ if b == 0.0 => return None,
                    _ => a / b,
                }
            }
        })
    }
}

impl Cmp {
    fn holds(self, a: f64, b: f64) -> bool {
        match self {
            Cmp::Less => a < b,
            Cmp::LessEq => a <= b,
            Cmp::More => a > b,
            Cmp::MoreEq => a >= b,
            Cmp::Eq => (a - b).abs() < 0.005,
            Cmp::NotEq => (a - b).abs() >= 0.005,
        }
    }
}

impl Node {
    pub fn matches(&self, t: &Track, cx: &Ctx) -> bool {
        match self {
            Node::All(ns) => ns.iter().all(|n| n.matches(t, cx)),
            Node::Any(ns) => ns.iter().any(|n| n.matches(t, cx)),
            Node::Not(n) => !n.matches(t, cx),
            Node::Tags(tags, v) => {
                let values: Vec<_> = tags.iter().flat_map(|tag| tag.values(t, cx)).collect();
                v.matches(&values.iter().map(|c| &**c).collect::<Vec<_>>())
            }
            Node::Compare(chain) => chain.iter().all(|(a, cmp, b)| {
                let dated = a.dated() || b.dated();
                let now = cx.now as f64;
                a.value(t, now, dated).zip(b.value(t, now, dated)).is_some_and(|(a, b)| cmp.holds(a, b))
            }),
            Node::Saved(name) => cx.saved(name).contains(&t.id),
            Node::Missing(tag) => tag.values(t, cx).is_empty(),
        }
    }
}

/// What the search field says, ready to match songs against.
#[derive(Debug, Clone)]
pub struct Search {
    node: Node,
    /// What's wrong with a query that didn't read as one, and is being taken as words.
    pub hint: Option<String>,
}

impl Search {
    pub fn new(text: &str) -> Search {
        let text = text.trim();
        match parse(text) {
            Ok(node) => Search { node, hint: None },
            Err(why) => {
                let meant = text.starts_with(['#', '&', '|', '@']) || text.split_once('=').is_some_and(|(l, _)| l.trim_end_matches('!').split(',').all(|n| Tag::named(n).is_some()));
                let words = text.split_whitespace().map(|w| Node::Tags(WORDS_IN.to_vec(), Value::Contains(fold(w)))).collect();
                Search { node: Node::All(words), hint: meant.then_some(why) }
            }
        }
    }

    pub fn matches(&self, t: &Track, cx: &Ctx) -> bool {
        self.node.matches(t, cx)
    }
}

/// Reads `text` as a query, or says why it isn't one. Plain words aren't.
pub fn parse(text: &str) -> Result<Node, String> {
    let mut p = Parser { s: text.chars().collect(), at: 0, depth: 0 };
    p.space();
    if p.eof() {
        return Ok(Node::All(Vec::new()));
    }
    if !matches!(p.peek(), Some('!' | '&' | '|' | '#' | '@' | '"' | '\'' | '/')) && !text.contains('=') {
        return Err("just words".into());
    }
    let n = p.query()?;
    p.space();
    if !p.eof() {
        return Err(format!("“{}” is left over at the end", p.rest()));
    }
    Ok(n)
}

struct Parser {
    s: Vec<char>,
    at: usize,
    depth: usize,
}

impl Parser {
    fn eof(&self) -> bool {
        self.at >= self.s.len()
    }

    fn peek(&self) -> Option<char> {
        self.s.get(self.at).copied()
    }

    fn rest(&self) -> String {
        self.s[self.at.min(self.s.len())..].iter().collect()
    }

    fn space(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.at += 1;
        }
    }

    fn accept(&mut self, c: char) -> bool {
        self.space();
        let ok = self.peek() == Some(c);
        self.at += usize::from(ok);
        ok
    }

    fn expect(&mut self, c: char) -> Result<(), String> {
        if self.accept(c) {
            return Ok(());
        }
        Err(match self.peek() {
            Some(got) => format!("expected “{c}” before “{got}”"),
            None => format!("“{c}” is missing at the end"),
        })
    }

    fn take(&mut self, ok: impl Fn(char) -> bool) -> String {
        let from = self.at;
        while self.peek().is_some_and(&ok) {
            self.at += 1;
        }
        self.s[from..self.at].iter().collect()
    }

    /// `(a, b, c)`, each read by `rule`.
    fn list<T>(&mut self, rule: fn(&mut Parser) -> Result<T, String>) -> Result<Vec<T>, String> {
        self.expect('(')?;
        self.deeper()?;
        let mut out = vec![rule(self)?];
        while self.accept(',') {
            out.push(rule(self)?);
        }
        self.expect(')')?;
        self.depth -= 1;
        Ok(out)
    }

    fn deeper(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > DEEPEST { Err("it's nested too deeply".into()) } else { Ok(()) }
    }

    fn query(&mut self) -> Result<Node, String> {
        self.space();
        if self.eof() {
            return Err("something is missing at the end".into());
        }
        if self.accept('!') {
            self.deeper()?;
            let n = self.query()?;
            self.depth -= 1;
            return Ok(Node::Not(Box::new(n)));
        }
        if self.accept('&') {
            return self.list(Parser::query).map(Node::All);
        }
        if self.accept('|') {
            return self.list(Parser::query).map(Node::Any);
        }
        if self.accept('#') {
            return self.list(Parser::compare).map(Node::All);
        }
        if self.accept('@') {
            return self.extension();
        }
        let start = self.at;
        if let Some((tags, not)) = self.tag_list()? {
            let v = self.value()?;
            let n = Node::Tags(tags, v);
            return Ok(if not { Node::Not(Box::new(n)) } else { n });
        }
        self.at = start;
        Ok(Node::Tags(WORDS_IN.to_vec(), self.value()?))
    }

    /// `artist, composer =` or `!=`, if that's what comes next.
    fn tag_list(&mut self) -> Result<Option<(Vec<Tag>, bool)>, String> {
        let mut names = Vec::new();
        loop {
            self.space();
            let name = self.take(|c| c.is_alphanumeric() || matches!(c, '~' | '_' | ' '));
            if name.trim().is_empty() {
                return Ok(None);
            }
            names.push(name);
            if !self.accept(',') {
                break;
            }
        }
        let not = self.accept('!');
        if !self.accept('=') {
            return Ok(None);
        }
        // In `|(beatles, artist = boa)` the first is a word by itself, not a tag.
        if names.len() > 1 && Tag::named(&names[0]).is_none() {
            return Ok(None);
        }
        let tags = names.iter().map(|n| Tag::named(n).ok_or_else(|| format!("there's no tag called “{}”", n.trim()))).collect::<Result<_, _>>()?;
        Ok(Some((tags, not)))
    }

    fn value(&mut self) -> Result<Value, String> {
        self.space();
        if self.accept('!') {
            self.deeper()?;
            let v = self.value()?;
            self.depth -= 1;
            return Ok(Value::Not(Box::new(v)));
        }
        if self.accept('|') {
            return self.list(Parser::value).map(Value::Any);
        }
        if self.accept('&') {
            return self.list(Parser::value).map(Value::All);
        }
        for quote in ['"', '\'', '/'] {
            if self.accept(quote) {
                return self.quoted(quote);
            }
        }
        let word = self.take(|c| !matches!(c, ',' | ')'));
        let word = word.trim();
        if word.is_empty() {
            return Err("there's nothing to look for".into());
        }
        Ok(Value::Contains(fold(word)))
    }

    /// The rest of a `"quoted"` value or a `/regular expression/`, and the letters after it.
    fn quoted(&mut self, quote: char) -> Result<Value, String> {
        let mut text = String::new();
        loop {
            match self.peek() {
                None => return Err(format!("the closing {quote} is missing")),
                Some(c) if c == quote => break,
                Some('\\') => {
                    let next = self.s.get(self.at + 1).copied();
                    // A regular expression's own escapes are left for it.
                    if quote == '/' && next != Some('/') {
                        text.push('\\');
                    }
                    text.extend(next);
                    self.at += 2;
                }
                Some(c) => {
                    text.push(c);
                    self.at += 1;
                }
            }
        }
        self.at += 1;
        let mods = self.take(|c| c.is_ascii_alphabetic());
        if let Some(bad) = mods.chars().find(|c| !"cisd".contains(*c)) {
            return Err(format!("“{bad}” after the closing {quote} means nothing"));
        }
        let accents = !mods.contains('d');
        if !accents {
            text = strip_accents(&text);
        }
        let pattern = if quote == '/' { text } else { format!("^(?:{})$", regex::escape(&text)) };
        let re = RegexBuilder::new(&pattern)
            .case_insensitive(!mods.contains('c'))
            .dot_matches_new_line(mods.contains('s'))
            .size_limit(1 << 20)
            .build()
            .map_err(|_| format!("/{pattern}/ isn't a regular expression"))?;
        Ok(Value::Regex { re, accents })
    }

    fn compare(&mut self) -> Result<Node, String> {
        let mut chain = Vec::new();
        let mut left = self.expr()?;
        loop {
            self.space();
            let next = (self.peek(), self.s.get(self.at + 1).copied());
            let (cmp, len) = match next {
                (Some('<'), Some('=')) => (Cmp::LessEq, 2),
                (Some('>'), Some('=')) => (Cmp::MoreEq, 2),
                (Some('!'), Some('=')) => (Cmp::NotEq, 2),
                (Some('='), Some('=')) => (Cmp::Eq, 2),
                (Some('<'), _) => (Cmp::Less, 1),
                (Some('>'), _) => (Cmp::More, 1),
                (Some('='), _) => (Cmp::Eq, 1),
                _ => break,
            };
            self.at += len;
            let right = self.expr()?;
            chain.push((left, cmp, right.clone()));
            left = right;
        }
        if chain.is_empty() { Err("#(…) needs a comparison, as in #(rating > 3)".into()) } else { Ok(Node::Compare(chain)) }
    }

    fn expr(&mut self) -> Result<Expr, String> {
        let mut left = self.term()?;
        loop {
            let op = if self.accept('+') { '+' } else if self.accept('-') { '-' } else { return Ok(left) };
            left = Expr::Op(Box::new(left), op, Box::new(self.term()?));
        }
    }

    fn term(&mut self) -> Result<Expr, String> {
        let mut left = self.factor()?;
        loop {
            let op = if self.accept('*') { '*' } else if self.accept('/') { '/' } else { return Ok(left) };
            left = Expr::Op(Box::new(left), op, Box::new(self.factor()?));
        }
    }

    fn factor(&mut self) -> Result<Expr, String> {
        self.deeper()?;
        let e = self.factor_inner();
        self.depth -= 1;
        e
    }

    fn factor_inner(&mut self) -> Result<Expr, String> {
        if self.accept('(') {
            let e = self.expr()?;
            self.expect(')')?;
            return Ok(e);
        }
        if self.accept('-') {
            return Ok(Expr::Neg(Box::new(self.factor()?)));
        }
        self.space();
        if self.peek().is_some_and(|c| c.is_ascii_digit()) {
            return self.number();
        }
        let name = self.take(|c| c.is_alphanumeric() || matches!(c, '~' | '#' | '_' | ' '));
        let name = name.trim();
        match name.to_lowercase().as_str() {
            "" => Err("a number or a tag is missing".into()),
            "now" => Ok(Expr::Now),
            // Midnight this morning, by the clock's day.
            "today" => Ok(Expr::Moment((crate::library::now() / 86_400 * 86_400) as f64)),
            _ => NumTag::named(name).map(Expr::Tag).ok_or_else(|| format!("there's no number called “{name}”")),
        }
    }

    fn number(&mut self) -> Result<Expr, String> {
        let from = self.at;
        if let Some(secs) = self.date() {
            return Ok(Expr::Moment(secs));
        }
        self.at = from;
        let digits = self.take(|c| c.is_ascii_digit() || c == '.');
        let mut n: f64 = digits.parse().map_err(|_| format!("“{digits}” isn't a number"))?;
        // 3:30, or 1:02:03.
        let mut clock = false;
        while self.peek() == Some(':') {
            self.at += 1;
            let part = self.take(|c| c.is_ascii_digit());
            n = n * 60.0 + part.parse::<f64>().map_err(|_| "a time is written 3:30".to_string())?;
            clock = true;
        }
        if clock {
            return Ok(Expr::Number(n));
        }
        self.space();
        let unit = self.take(char::is_alphabetic).to_lowercase();
        let by = match unit.as_str() {
            "" => 1.0,
            "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
            "min" | "mins" | "minute" | "minutes" => 60.0,
            "h" | "hour" | "hours" => 3600.0,
            "day" | "days" => 86_400.0,
            "week" | "weeks" => 7.0 * 86_400.0,
            "month" | "months" => 30.0 * 86_400.0,
            "year" | "years" => 365.0 * 86_400.0,
            "k" | "kb" => 1024.0,
            "m" | "mb" => 1024.0 * 1024.0,
            "g" | "gb" => 1024.0 * 1024.0 * 1024.0,
            _ => return Err(format!("“{unit}” isn't a unit of time or size")),
        };
        Ok(Expr::Number(n * by))
    }

    /// `2026-01-31` or `2026-01`, as the moment it began.
    fn date(&mut self) -> Option<f64> {
        let y: i64 = Some(self.take(|c| c.is_ascii_digit())).filter(|y| y.len() == 4)?.parse().ok()?;
        let mut part = |most: i64| -> Option<i64> {
            if self.peek() != Some('-') || !self.s.get(self.at + 1).is_some_and(char::is_ascii_digit) {
                return None;
            }
            self.at += 1;
            self.take(|c| c.is_ascii_digit()).parse().ok().filter(|v| (1..=most).contains(v))
        };
        let m = part(12)?;
        let d = part(31).unwrap_or(1);
        // Howard Hinnant's days-from-civil.
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        Some(((era * 146_097 + doe - 719_468) * 86_400) as f64)
    }

    fn extension(&mut self) -> Result<Node, String> {
        self.expect('(')?;
        self.space();
        let name = self.take(char::is_alphanumeric).to_lowercase();
        self.expect(':')?;
        let body = self.take(|c| c != ')').trim().to_string();
        self.expect(')')?;
        match name.as_str() {
            "saved" => Ok(Node::Saved(body)),
            "missing" => Tag::named(&body).map(Node::Missing).ok_or_else(|| format!("there's no tag called “{body}”")),
            _ => Err(format!("@({name}: …) isn't something Stereo knows; there's saved and missing")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{Library, now};
    use crate::smart::{Field, Op, Rule, SmartList};

    fn lib() -> Library {
        let mut lib = Library::default();
        let day = 86_400;
        let mut add = |title: &str, artist: &str, genre: &str, rating: u8, secs: f32, days: u64| {
            lib.add(Track {
                path: format!("/m/{artist}/{title}.flac").into(),
                title: title.into(),
                artist: artist.into(),
                genre: genre.into(),
                rating,
                plays: u32::from(rating) * 2,
                skips: 3,
                duration: secs,
                year: Some(2000 + u32::from(rating)),
                added: now() - days * day - 60,
                ..Track::default()
            })
            .unwrap()
        };
        let a = add("Help!", "The Beatles", "Rock", 5, 139.0, 0);
        add("Hoppípolla", "Sigur Rós", "Post-Rock", 4, 268.0, 10);
        add("So What", "Miles Davis", "Jazz", 0, 562.0, 100);
        add("Concerto #1", "BoA", "", 2, 200.5, 400);
        lib.get_mut(a).unwrap().last_played = Some(now() - 100);
        lib.new_playlist("Chilled Out", vec![a]);
        lib.new_smart(SmartList { name: "Good".into(), rules: vec![Rule { field: Field::Rating, op: Op::Greater, value: "3".into() }], ..SmartList::default() });
        lib
    }

    fn find(q: &str) -> Vec<String> {
        let lib = lib();
        let s = Search::new(q);
        assert_eq!(s.hint, None, "{q}");
        let cx = Ctx::new(&lib);
        lib.tracks.iter().filter(|t| s.matches(t, &cx)).map(|t| t.title.clone()).collect()
    }

    const HELP: &str = "Help!";
    const HOP: &str = "Hoppípolla";
    const SO: &str = "So What";
    const CON: &str = "Concerto #1";

    #[test]
    fn plain_words_match_anywhere_whatever_they_hold() {
        assert_eq!(find(""), [HELP, HOP, SO, CON]);
        assert_eq!(find("sigur ros"), [HOP]);
        assert_eq!(find("concerto #1"), [CON]);
        assert_eq!(find("davis, miles").len(), 0, "a comma is part of the word");
        assert_eq!(find("help!"), [HELP]);
        assert!(find("!!!").is_empty(), "a band's name, not three nots");
    }

    #[test]
    fn tags_quotes_and_regular_expressions() {
        assert_eq!(find("artist = beatles"), [HELP]);
        assert_eq!(find("genre = rock"), [HELP, HOP]);
        assert_eq!(find("genre = \"rock\""), [HELP]);
        assert_eq!(find("genre != rock"), [SO, CON]);
        assert_eq!(find("genre = !rock"), [SO, CON]);
        assert_eq!(find("artist = \"boa\""), [CON]);
        assert!(find("artist = \"boa\"c").is_empty());
        assert_eq!(find("artist = \"BoA\"c"), [CON]);
        assert_eq!(find("artist = \"Sigur Ros\"d"), [HOP]);
        assert!(find("artist = \"Sigur Ros\"").is_empty());
        assert_eq!(find("/^so/"), [SO]);
        assert_eq!(find(r"filename = /\/m\/BoA/"), [CON]);
        assert_eq!(find("genre = \"\""), [CON]);
        assert_eq!(find("title, artist = |(help, miles)"), [HELP, SO]);
    }

    #[test]
    fn queries_combine() {
        assert_eq!(find("!rock"), [SO, CON]);
        assert_eq!(find("&(rock, !beatles)"), [HOP]);
        assert_eq!(find("|(beatles, artist = boa)"), [HELP, CON]);
        assert_eq!(find("!|(rock, jazz)"), [CON]);
        assert_eq!(find("&(genre = &(rock, !post), #(rating > 3))"), [HELP]);
    }

    #[test]
    fn numbers_times_and_dates_compare() {
        assert_eq!(find("#(rating >= 4)"), [HELP, HOP]);
        assert_eq!(find("#(2:00 < length < 3:21)"), [HELP, CON]);
        assert_eq!(find("#(added < 2 weeks)"), [HELP, HOP]);
        assert_eq!(find("#(added > 1 year)"), [CON]);
        assert_eq!(find("#(lastplayed > 1 day)"), [HOP, SO, CON], "never played was long ago");
        assert_eq!(find("#(plays > skips * 2)"), [HELP, HOP]);
        assert_eq!(find("#(year = 2005, rating = 5)"), [HELP]);
        assert_eq!(find("#(added > 1999-12-31)").len(), 4);
        assert!(find("#(added < 1999-12)").is_empty());
        assert_eq!(find("#(plays + 1 - 1 = 4)"), [CON]);
        assert_eq!(find("#(bpm > 1)").len(), 0, "songs without a tempo have none to compare");
    }

    #[test]
    fn dates_count_from_1970() {
        let mut p = Parser { s: "1970-01-02".chars().collect(), at: 0, depth: 0 };
        assert_eq!(p.date(), Some(86_400.0));
        let mut p = Parser { s: "2000-02-29".chars().collect(), at: 0, depth: 0 };
        assert_eq!(p.date(), Some(951_782_400.0));
    }

    #[test]
    fn playlists_and_saved_searches_can_be_asked_about() {
        assert_eq!(find("playlists = chilled"), [HELP]);
        assert_eq!(find("~playlists = \"\"").len(), 3);
        assert_eq!(find("&(@(saved: good), !beatles)"), [HOP]);
        assert_eq!(find("@(missing: genre)"), [CON]);
    }

    #[test]
    fn a_smart_playlist_that_names_itself_ends() {
        let mut lib = lib();
        lib.new_smart(SmartList { name: "Loop".into(), rules: vec![Rule { field: Field::Search, op: Op::Matches, value: "@(saved: Loop)".into() }], ..SmartList::default() });
        assert!(Ctx::new(&lib).saved("loop").is_empty());
    }

    #[test]
    fn an_unfinished_query_is_words_with_a_hint() {
        for q in ["#(rating > ", "artist = ", "&(a, b", "#(rating)", "artist = /(/", "#(nonsense = 3)", "@(what: x)"] {
            let s = Search::new(q);
            assert!(s.hint.is_some(), "{q}");
        }
        assert_eq!(Search::new("e=mc2").hint, None, "no such tag, so it's words");
        assert!(Search::new(&"!".repeat(100_000)).hint.is_none());
        assert!(Search::new(&format!("{}a", "&(".repeat(100_000))).hint.is_some());
    }
}
