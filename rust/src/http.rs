//! As much HTTP as the plugins, a browser and this program itself need: one question for each connection.
use crate::letters;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// Longer lines and more headers than these nobody sends.
const LINE: u64 = 65536;
const HEADERS: usize = 99;

pub struct Request {
    /// The first line, for the log.
    pub line: String,
    pub method: String,
    pub path: String,
    headers: Vec<(String, String)>,
}

/// A request nobody can answer: the number and the words for it.
pub type Refusal = (u16, String);

impl Request {
    /// None when the caller hung up, or took too long.
    pub fn read(from: &mut impl BufRead) -> Option<Result<Request, Refusal>> {
        let line = match read_line(from)? {
            Ok(line) => line,
            Err(()) => return Some(Err((414, "Request-URI Too Long".into()))),
        };
        let words = letters::words(&line);
        let (method, path) = match words[..] {
            [] => return None,
            [method, path, version] if version.starts_with("HTTP/1.") => (method, path),
            ["GET", path] => ("GET", path),
            _ => return Some(Err((400, format!("Bad request syntax ({})", crate::sys::quoted(&line))))),
        };
        // Two slashes in front would look like the name of a computer.
        let path = if path.starts_with("//") { format!("/{}", path.trim_start_matches('/')) } else { path.to_owned() };
        let mut request = Request { method: method.to_owned(), path, headers: Vec::new(), line: String::new() };
        if words.len() == 3 {
            for count in 0.. {
                let header = match read_line(from)? {
                    Ok(header) => header,
                    Err(()) => return Some(Err((431, "Line too long".into()))),
                };
                if header.is_empty() {
                    break;
                }
                if count >= HEADERS {
                    return Some(Err((431, "Too many headers".into())));
                }
                if let Some((name, value)) = header.split_once(':') {
                    request.headers.push((name.to_lowercase(), value.trim().to_owned()));
                }
            }
        }
        request.line = line;
        Some(Ok(request))
    }

    /// The first header of this name, or nothing. name: in small letters.
    pub fn header(&self, name: &str) -> &str {
        self.headers.iter().find(|h| h.0 == name).map_or("", |h| &h.1)
    }
}

/// A line without its end; an empty one when the caller has nothing more to say. The error: it is too long.
fn read_line(from: &mut impl BufRead) -> Option<Result<String, ()>> {
    let mut line = Vec::new();
    from.take(LINE + 1).read_until(b'\n', &mut line).ok()?;
    if line.len() as u64 > LINE {
        return Some(Err(()));
    }
    let line: String = line.iter().map(|&b| char::from(b)).collect();
    Some(Ok(line.trim_end_matches(['\r', '\n']).to_owned()))
}

pub fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        414 => "Request-URI Too Long",
        415 => "Unsupported Media Type",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        _ => "Internal Server Error",
    }
}

/// Sends an answer and closes the connection. It has to say so: the plugins would send their next question into it before they notice.
/// last: after the caller, if he does so within a second.
pub fn answer(to: &mut TcpStream, code: u16, kind: &str, body: &str, last: bool) -> io::Result<()> {
    let head = format!(
        "HTTP/1.0 {code} {}\r\nServer: SkipMark\r\nConnection: close\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\n\r\n",
        reason(code),
        body.len()
    );
    to.write_all((head + body).as_bytes())?;
    if last {
        to.set_read_timeout(Some(Duration::from_secs(1)))?;
        _ = to.read(&mut [0]);
    }
    to.shutdown(std::net::Shutdown::Write)
}

/// Asks a program on this computer. Returns the number of the answer and its text.
pub fn ask(port: u16, method: &str, path: &str) -> io::Result<(u16, String)> {
    const PATIENCE: Duration = Duration::from_secs(5);
    let mut to = TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), PATIENCE)?;
    to.set_read_timeout(Some(PATIENCE))?;
    to.set_write_timeout(Some(PATIENCE))?;
    let length = if method == "POST" { "Content-Length: 0\r\n" } else { "" };
    to.write_all(format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{length}Connection: close\r\n\r\n").as_bytes())?;
    let mut from = BufReader::new(to.take(1 << 20));
    let mut line = String::new();
    from.read_line(&mut line)?;
    let strange = || io::Error::new(io::ErrorKind::InvalidData, "not an answer in HTTP");
    let code = line.strip_prefix("HTTP/").and_then(|l| l.split(' ').nth(1)).and_then(|c| c.trim().parse().ok()).ok_or_else(strange)?;
    let mut length = None;
    loop {
        line.clear();
        if from.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok();
        }
    }
    let mut body = Vec::new();
    from.take(length.unwrap_or(u64::MAX)).read_to_end(&mut body)?;
    Ok((code, String::from_utf8_lossy(&body).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn read(text: &str) -> Option<Result<Request, Refusal>> {
        Request::read(&mut text.as_bytes())
    }

    #[test]
    fn who_closes_the_connection() {
        let here = TcpListener::bind("127.0.0.1:0").unwrap();
        for last in [false, true] {
            let mut caller = TcpStream::connect(here.local_addr().unwrap()).unwrap();
            let mut to = here.accept().unwrap().0;
            let server = thread::spawn(move || answer(&mut to, 200, "text/plain", "hello", last));
            caller.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
            let mut heard = Vec::new();
            assert_eq!((caller.read_to_end(&mut heard).is_err(), heard.ends_with(b"hello")), (last, true));
            drop(caller);
            server.join().unwrap().unwrap();
        }
    }

    #[test]
    fn requests() {
        let r = read("POST //stop HTTP/1.1\r\nHost: a:1\r\nCONTENT-length:  5 \r\nhost: b\r\n\r\nabcde").unwrap().unwrap();
        assert_eq!(
            (r.method.as_str(), r.path.as_str(), r.header("host"), r.header("content-length"), r.header("x")),
            ("POST", "/stop", "a:1", "5", "")
        );
        assert!(read("").is_none() && read("\r\n\r\n").is_none());
        assert_eq!(read("GET / HTTP/1.1\r\nHost: a").unwrap().unwrap().header("host"), "a");
        assert_eq!(read(&format!("GET / HTTP/1.1\r\n{}\r\n", "a: b\r\n".repeat(99))).unwrap().unwrap().headers.len(), 99);
        for (text, code) in [("GET\r\n", 400), ("GET / FTP/1.0\r\n\r\n", 400), ("POST /\r\n", 400), ("a b c d\r\n", 400)] {
            assert_eq!(read(text).unwrap().err().unwrap().0, code, "{text}");
        }
        assert_eq!(read(&"x".repeat(70_000)).unwrap().err().unwrap().0, 414);
        assert_eq!(read(&format!("GET / HTTP/1.1\r\n{}\r\n", "a: b\r\n".repeat(100))).unwrap().err().unwrap().0, 431);
    }
}
