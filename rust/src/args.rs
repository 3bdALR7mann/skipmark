//! The command line, read by the rules of Python's argparse: the shortcuts and scripts of the users were written for them.
use crate::letters::digit;
use crate::sys::quoted;

/// What a program understands.
pub struct Command {
    /// Every option, and the name of its value if it takes one.
    pub options: &'static [(&'static str, Option<&'static str>)],
    pub target: Option<&'static str>,
    /// What `--help` says below the usage.
    pub help: &'static str,
}

/// What was asked for: options in their order, and the target.
#[derive(Debug, Default, PartialEq)]
pub struct Line {
    pub options: Vec<(&'static str, Option<String>)>,
    pub target: Option<String>,
}

impl Line {
    pub fn has(&self, option: &str) -> bool {
        self.options.iter().any(|o| o.0 == option)
    }

    /// All values of an option.
    pub fn values(&self, option: &str) -> impl Iterator<Item = &str> {
        self.options.iter().filter(move |o| o.0 == option).filter_map(|o| o.1.as_deref())
    }
}

/// Why the program ends at once.
#[derive(Debug, PartialEq)]
pub enum End {
    /// To the standard output, and all is well.
    Help(String),
    /// To the standard error, with 2 as the answer.
    Wrong(String),
}

enum Word<'a> {
    Plain,
    Known(&'static str, Option<&'a str>),
    Unknown,
}

const HELP: &str = "-h/--help";

/// A number below zero, as `-5` or `-.5`, is no option.
fn is_negative(word: &str) -> bool {
    let digits = |t: &str| !t.is_empty() && t.chars().all(|c| digit(c).is_some());
    let Some(number) = word.strip_prefix('-') else { return false };
    digits(number) || number.split_once('.').is_some_and(|(whole, rest)| (whole.is_empty() || digits(whole)) && digits(rest))
}

impl Command {
    fn usage(&self, program: &str) -> String {
        let begin = format!("usage: {program}");
        let options = self.options.iter().map(|(name, value)| value.map_or(format!("[{name}]"), |v| format!("[{name} {v}]")));
        let options: Vec<String> = std::iter::once("[-h]".to_owned()).chain(options).collect();
        let target: Vec<String> = self.target.iter().map(|&t| t.to_owned()).collect();
        let whole = format!("{begin} {}", [options.clone(), target.clone()].concat().join(" "));
        if whole.len() <= 78 {
            return whole + "\n";
        }
        let (margin, mut out) = (begin.len() + 1, begin);
        let mut at = out.len();
        for (group, words) in [options, target].iter().enumerate() {
            for (k, word) in words.iter().enumerate() {
                if at + 1 + word.len() > 78 || (group > 0 && k == 0) {
                    out += &format!("\n{}{word}", " ".repeat(margin));
                    at = margin + word.len();
                } else {
                    out += &format!(" {word}");
                    at += 1 + word.len();
                }
            }
        }
        out + "\n"
    }

    fn look<'a>(&self, word: &'a str) -> Result<Word<'a>, String> {
        if !word.starts_with('-') || word == "-" {
            return Ok(Word::Plain);
        }
        let (name, value) = word.split_once('=').map_or((word, None), |(n, v)| (n, Some(v)));
        let names = || std::iter::once("--help").chain(self.options.iter().map(|o| o.0));
        if name == "-" {
            return Err(format!("ambiguous option: {word} could match -h, {}", names().collect::<Vec<_>>().join(", ")));
        }
        if let Some(rest) = word.strip_prefix("-h") {
            // More letters could be more options, but there is no other one with a single letter.
            let value = rest.strip_prefix('=').or(rest.starts_with('-').then_some(rest));
            return Ok(Word::Known(HELP, value));
        }
        let mut found: Vec<&'static str> = names().filter(|n| *n == name).collect();
        if found.is_empty() && name.starts_with("--") {
            found = names().filter(|n| n.starts_with(name)).collect();
        }
        match found[..] {
            [name] => Ok(Word::Known(if name == "--help" { HELP } else { name }, value)),
            [] => Ok(if is_negative(word) || word.contains(' ') { Word::Plain } else { Word::Unknown }),
            _ => Err(format!("ambiguous option: {word} could match {}", found.join(", "))),
        }
    }

    /// check: is this value of this option any good? If not, why.
    pub fn read(&self, program: &str, words: &[String], check: impl Fn(&str, &str) -> Result<(), String>) -> Result<Line, End> {
        let wrong = |what: String| End::Wrong(format!("{}{program}: error: {what}\n", self.usage(program)));
        let (mut line, mut extra, mut k, mut only_plain) = (Line::default(), Vec::new(), 0, false);
        // The word behind the target.
        let mut behind = 0;
        while k < words.len() {
            let word = words[k].as_str();
            k += 1;
            if word == "--" && !only_plain {
                only_plain = true;
                // It goes with the target, in front of it or behind it. Everywhere else it is a word too many.
                if self.target.is_none() || (line.target.is_some() && behind != k - 1) {
                    extra.push(word);
                }
                continue;
            }
            match if only_plain { Word::Plain } else { self.look(word).map_err(wrong)? } {
                Word::Plain if self.target.is_some() && line.target.is_none() => (line.target, behind) = (Some(word.to_owned()), k),
                Word::Plain | Word::Unknown => extra.push(word),
                Word::Known(name, value) => {
                    if !self.options.iter().any(|o| o.0 == name && o.1.is_some()) {
                        if let Some(v) = value {
                            return Err(wrong(format!("argument {name}: ignored explicit argument {}", quoted(v))));
                        }
                        if name == HELP {
                            return Err(End::Help(format!("{}{}", self.usage(program), self.help)));
                        }
                        line.options.push((name, None));
                        continue;
                    }
                    let value = match value {
                        Some(v) => v,
                        None => {
                            let next = words.get(k).filter(|w| *w != "--" && matches!(self.look(w), Ok(Word::Plain)));
                            k += 1;
                            next.ok_or_else(|| wrong(format!("argument {name}: expected one argument")))?
                        }
                    };
                    check(name, value).map_err(|why| wrong(format!("argument {name}: {why}")))?;
                    line.options.push((name, Some(value.to_owned())));
                }
            }
        }
        if let Some(target) = self.target.filter(|_| line.target.is_none()) {
            return Err(wrong(format!("the following arguments are required: {target}")));
        }
        if extra.is_empty() { Ok(line) } else { Err(wrong(format!("unrecognized arguments: {}", extra.join(" ")))) }
    }
}

/// The name this program was started with.
pub fn program() -> String {
    std::env::args().next().map_or_else(|| "skipmark".into(), |p| crate::paths::name(&p).to_owned())
}

/// The words behind it.
pub fn words() -> Vec<String> {
    std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect()
}
