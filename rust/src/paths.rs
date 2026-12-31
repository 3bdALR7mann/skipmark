//! Names of files and folders as text, taken apart as Python does it. The names of the cache are made of these texts.
use std::path::Path;

const WINDOWS: bool = cfg!(windows);

fn is_slash(c: char) -> bool {
    c == '/' || (WINDOWS && c == '\\')
}

/// How many bytes at the beginning name the drive (or the shared folder of another computer) and the root.
fn root(path: &str) -> usize {
    let after = |from: usize, slashes: usize| {
        // The place behind so many slashes, or the end.
        path[from..].match_indices(is_slash).nth(slashes).map_or(path.len(), |(k, _)| from + k)
    };
    let b = path.as_bytes();
    let slash = |k: usize| b.get(k).is_some_and(|&c| is_slash(c.into()));
    if !WINDOWS {
        return path.len() - path.trim_start_matches('/').len();
    }
    if slash(0) && slash(1) {
        // \\computer\folder\, or \\?\UNC\computer\folder\, which means the same.
        let long = path.get(..8).is_some_and(|p| p.replace('/', "\\").eq_ignore_ascii_case("\\\\?\\UNC\\"));
        let end = after(if long { 8 } else { 2 }, 1);
        return if slash(end) { end + 1 } else { end };
    }
    if b.get(1) == Some(&b':') { if slash(2) { 3 } else { 2 } } else { usize::from(slash(0)) }
}

/// The folder and the name in it.
pub fn split(path: &str) -> (&str, &str) {
    let root = root(path);
    let at = path[root..].rfind(is_slash).map_or(root, |k| root + k + 1);
    let (head, name) = path.split_at(at);
    (if at > root { &head[..root + head[root..].trim_end_matches(is_slash).len()] } else { head }, name)
}

pub fn folder(path: &str) -> &str {
    split(path).0
}

pub fn name(path: &str) -> &str {
    split(path).1
}

/// The path without its extension, and the extension with its dot. A name that begins with a dot is no extension.
pub fn extension(path: &str) -> (&str, &str) {
    let begin = path.rfind(is_slash).map_or(0, |k| k + 1);
    let lead = begin + path[begin..].len() - path[begin..].trim_start_matches('.').len();
    path[lead..].rfind('.').map_or((path, ""), |k| path.split_at(lead + k))
}

/// The name of the file without its extension.
pub fn stem(path: &str) -> &str {
    extension(name(path)).0
}

/// Is it one of the kinds the engine reads?
pub fn is_video(path: &str) -> bool {
    const KINDS: [&str; 11] = [".mkv", ".mp4", ".m4v", ".avi", ".mov", ".ts", ".m2ts", ".webm", ".wmv", ".mpg", ".mpeg"];
    KINDS.contains(&extension(path).1.to_lowercase().as_str())
}

pub fn join(folder: &str, name: &str) -> String {
    // `C:` alone is the folder this drive is in at the moment.
    let drive = WINDOWS && folder.ends_with(':') && root(folder) == folder.len();
    let joined = folder.is_empty() || folder.ends_with(is_slash) || drive;
    format!("{folder}{}{name}", if joined { "" } else { std::path::MAIN_SEPARATOR_STR })
}

/// The whole path, whatever folder the program was started in.
pub fn absolute(path: &str) -> String {
    // Windows takes dots and blanks from the end of a name, but not in front of a slash.
    let begin = root(path);
    let path = if path.is_empty() { "." } else { &path[..begin + path[begin..].trim_end_matches(is_slash).len()] };
    let whole = std::path::absolute(Path::new(path)).map_or_else(|_| path.to_owned(), |p| p.to_string_lossy().into_owned());
    if WINDOWS && !whole.starts_with(r"\\?\") {
        return whole;
    }
    // The standard library leaves `..` in place, because of links, and everything behind `\\?\`; Python takes it out.
    let root = root(&whole);
    let mut parts: Vec<&str> = Vec::new();
    for part in whole[root..].split(is_slash).filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." { _ = parts.pop() } else { parts.push(part) }
    }
    let begin = if WINDOWS { whole[..root].replace('/', "\\") } else { whole[..root].to_owned() };
    begin + &parts.join(std::path::MAIN_SEPARATOR_STR)
}

/// Puts the variables of the system in their places: `$NAME` and `${NAME}`, on Windows `%NAME%` too. One that does not exist stays as
/// it is written.
pub fn expanded(path: &str) -> String {
    let (mut out, mut rest) = (String::new(), path);
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        if WINDOWS && (c == '%' || c == '$') && after.starts_with(c) {
            out.push(c);
            rest = &after[1..];
            continue;
        }
        let up_to = |end: char| after.find(end).map_or((rest.len(), None), |k| (k + 2, Some(&after[..k])));
        let (size, name) = match c {
            '\'' if WINDOWS => (up_to(c).0, None),
            '%' if WINDOWS => up_to(c),
            '$' if after.starts_with('{') => (up_to('}').0, up_to('}').1.map(|name| &name[1..])),
            '$' => {
                let k = after.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || (WINDOWS && c == '-'))).unwrap_or(after.len());
                (k + 1, Some(&after[..k]))
            }
            _ => (c.len_utf8(), None),
        };
        let (piece, next) = rest.split_at(size);
        out += name.and_then(|name| std::env::var(name).ok()).as_deref().unwrap_or(piece);
        rest = next;
    }
    out
}

/// Do both mean the same place? Windows does not look at big and small letters.
pub fn same(a: &str, b: &str) -> bool {
    plain(a) == plain(b)
}

/// The same text for all ways to write a path that differ only in slashes and in large and small letters.
pub fn plain(path: &str) -> String {
    if WINDOWS { path.replace('/', "\\").to_lowercase() } else { path.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(extension("a.b/c.d.mkv"), ("a.b/c.d", ".mkv"));
        assert_eq!(extension("a/.hidden"), ("a/.hidden", ""));
        assert_eq!(extension("a/..x.y"), ("a/..x", ".y"));
        assert_eq!(extension("a.b/c"), ("a.b/c", ""));
        assert_eq!(stem("x/Show.S01E02.mkv"), "Show.S01E02");
        assert!(is_video("A.MKV") && is_video("b.m2ts") && !is_video(".mkv") && !is_video("a.txt"));
    }

    #[test]
    fn variables() {
        let path = std::env::var("PATH").unwrap();
        for text in ["$PATH/a", "${PATH}/a"] {
            assert_eq!(expanded(text), format!("{path}/a"));
        }
        for text in ["", "a", "$", "${PATH", "$no_such_name/${no such name}", "100%", "it's"] {
            assert_eq!(expanded(text), text);
        }
        if WINDOWS {
            assert_eq!(expanded("%path%%%$$'%PATH%'%no such name%%"), format!("{path}%$'%PATH%'%no such name%%"));
        }
    }

    #[cfg(windows)]
    #[test]
    fn folders() {
        for (path, folder, name) in [
            (r"C:\a\b.mkv", r"C:\a", "b.mkv"),
            (r"C:\b.mkv", r"C:\", "b.mkv"),
            (r"C:\a\\b", r"C:\a", "b"),
            (r"C:b", "C:", "b"),
            (r"\\pc\films\b", r"\\pc\films\", "b"),
            (r"\\pc\films", r"\\pc\films", ""),
            (r"\\?\UNC\pc\films\a\b", r"\\?\UNC\pc\films\a", "b"),
            ("a/b", "a", "b"),
            ("b", "", "b"),
        ] {
            assert_eq!(split(path), (folder, name), "{path}");
        }
        assert_eq!(join("C:", "a"), "C:a");
        assert_eq!(join("a/b", "c"), r"a/b\c");
        assert_eq!(join(r"\\pc\films", "a"), r"\\pc\films\a");
        assert_eq!(absolute(r"C:/a\..\b\.\c\"), r"C:\b\c");
        assert_eq!(absolute(r"\\?\C:\a/b\..\c.mkv"), r"\\?\C:\a\c.mkv");
        assert_eq!(absolute(""), absolute("."));
        assert!(same("C:/A", r"c:\a"));
    }
}
