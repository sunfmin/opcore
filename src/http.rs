//! The Core's HTTP: HTTP/1.1 over rustls with graviola's crypto (no C, ADR
//! 0001), to `https://*.1password.com` only. One kept-alive connection per
//! host, since a sign-in is several requests to the same one.
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

/// The only domain the host reaches (CLAUDE.md, ADR 0001).
const DOMAIN: &str = ".1password.com";
const TIMEOUT: Duration = Duration::from_secs(60);

/// Where a request goes, once its URL is allowed.
#[derive(Debug, PartialEq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    /// The path and query, `/` at least.
    pub path: String,
}

/// `url` if it is `https://<name>.1password.com[:port]/...`; else why not,
/// the URL in it.
pub fn allowed(url: &str) -> Result<Target, String> {
    let refuse = |why: &str| Err(format!("refused {url}: {why}"));
    let Some(rest) = url.strip_prefix("https://") else {
        return refuse("only https:// is reached");
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    if authority.contains('@') {
        return refuse("a URL with user info is not reached");
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => match p.parse::<u16>() {
            Ok(p) => (h, p),
            Err(_) => return refuse("its port is not a number"),
        },
        None => (authority, 443),
    };
    let host = host.to_ascii_lowercase();
    let name = host.strip_suffix(DOMAIN).unwrap_or("");
    if name.is_empty() || name.ends_with('.') {
        return refuse("only hosts under 1password.com are reached");
    }
    let path = path.split('#').next().unwrap_or("");
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    Ok(Target { host, port, path })
}

/// Header names to their values. In an answer, each name is lowercased and
/// a repeated one's values are joined by `,`.
pub type Headers = BTreeMap<String, String>;

pub struct Response {
    pub status: u16,
    pub headers: Headers,
    pub body: Vec<u8>,
}

type Tls = StreamOwned<ClientConnection, TcpStream>;

type Key = (String, u16);

/// Opens a connection to a host and port: TLS over TCP, or a test's script.
pub trait Dial {
    type Conn: Read + Write;
    fn dial(&self, key: &Key) -> std::io::Result<Self::Conn>;
}

/// Dials `*.1password.com` over TLS.
pub struct TlsDial(Arc<ClientConfig>);

pub struct Http<D: Dial = TlsDial> {
    dial: D,
    open: HashMap<Key, BufReader<D::Conn>>,
}

impl Http {
    pub fn new() -> Http {
        let roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let tls =
            ClientConfig::builder_with_provider(Arc::new(rustls_graviola::default_provider()))
                .with_safe_default_protocol_versions()
                .expect("graviola offers TLS 1.2 and 1.3")
                .with_root_certificates(roots)
                .with_no_client_auth();
        Http {
            dial: TlsDial(Arc::new(tls)),
            open: HashMap::new(),
        }
    }
}

impl<D: Dial> Http<D> {
    /// Sends one request to an allowed URL and reads its whole answer. A
    /// kept connection the server has closed is opened again once.
    pub fn send(
        &mut self,
        method: &str,
        url: &str,
        headers: &Headers,
        body: &[u8],
    ) -> Result<Response, String> {
        let t = allowed(url)?;
        let mut head = format!("{method} {} HTTP/1.1\r\nHost: {}\r\n", t.path, t.host);
        for (k, v) in headers {
            let k = k.to_ascii_lowercase();
            if !matches!(k.as_str(), "host" | "content-length" | "connection") {
                head.push_str(&format!("{k}: {v}\r\n"));
            }
        }
        if !body.is_empty() || !matches!(method, "GET" | "HEAD") {
            head.push_str(&format!("content-length: {}\r\n", body.len()));
        }
        head.push_str("\r\n");
        let key = (t.host.clone(), t.port);
        let fail = |e: std::io::Error| format!("{method} {url}: {e}");
        let reused = self.open.contains_key(&key);
        let answer = match self.exchange(&key, head.as_bytes(), body) {
            Err(Fresh::Stale) if reused => {
                self.open.remove(&key);
                self.exchange(&key, head.as_bytes(), body)
            }
            other => other,
        };
        if !matches!(answer, Ok((_, true))) || method == "HEAD" {
            self.open.remove(&key);
        }
        answer.map(|(r, _)| r).map_err(|e| match e {
            Fresh::Stale => fail(std::io::ErrorKind::UnexpectedEof.into()),
            Fresh::Io(e) => fail(e),
        })
    }

    fn exchange(&mut self, key: &Key, head: &[u8], body: &[u8]) -> Result<(Response, bool), Fresh> {
        if !self.open.contains_key(key) {
            let c = self.dial.dial(key).map_err(Fresh::Io)?;
            self.open.insert(key.clone(), BufReader::new(c));
        }
        let conn = self.open.get_mut(key).expect("just opened");
        let w = conn.get_mut();
        w.write_all(head)
            .and_then(|_| w.write_all(body))
            .and_then(|_| w.flush())
            .map_err(|_| Fresh::Stale)?;
        read_response(conn)
    }
}

impl Dial for TlsDial {
    type Conn = Tls;
    fn dial(&self, (host, port): &Key) -> std::io::Result<Tls> {
        let name = ServerName::try_from(host.clone()).map_err(std::io::Error::other)?;
        let conn = ClientConnection::new(self.0.clone(), name).map_err(std::io::Error::other)?;
        let addr = std::net::ToSocketAddrs::to_socket_addrs(&(host.as_str(), *port))?
            .next()
            .ok_or_else(|| std::io::Error::other("no address"))?;
        let tcp = TcpStream::connect_timeout(&addr, TIMEOUT)?;
        tcp.set_read_timeout(Some(TIMEOUT))?;
        tcp.set_write_timeout(Some(TIMEOUT))?;
        tcp.set_nodelay(true)?;
        Ok(StreamOwned::new(conn, tcp))
    }
}

enum Fresh {
    /// The connection was closed before any byte of an answer.
    Stale,
    Io(std::io::Error),
}

/// One answer from `r`, and whether the connection may be kept.
fn read_response(r: &mut impl BufRead) -> Result<(Response, bool), Fresh> {
    let mut line = String::new();
    match r.read_line(&mut line) {
        Ok(0) | Err(_) => return Err(Fresh::Stale),
        Ok(_) => {}
    }
    let bad = |what: &str| Fresh::Io(std::io::Error::other(format!("bad HTTP answer: {what}")));
    let status: u16 = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| bad("status line"))?;
    let mut headers = Headers::new();
    loop {
        line.clear();
        r.read_line(&mut line).map_err(Fresh::Io)?;
        let l = line.trim_end_matches(['\r', '\n']);
        if l.is_empty() {
            break;
        }
        let (k, v) = l.split_once(':').ok_or_else(|| bad("header"))?;
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
        headers
            .entry(k)
            .and_modify(|old| {
                old.push(',');
                old.push_str(v);
            })
            .or_insert_with(|| v.to_string());
    }
    let header = |n: &str| headers.get(n).map(String::as_str);
    let mut keep = !header("connection").is_some_and(|v| v.eq_ignore_ascii_case("close"));
    let mut body = Vec::new();
    if status == 204 || status == 304 || (100..200).contains(&status) {
    } else if header("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        read_chunked(r, &mut body).map_err(Fresh::Io)?;
    } else if let Some(n) = header("content-length") {
        let n: u64 = n.parse().map_err(|_| bad("content-length"))?;
        r.take(n).read_to_end(&mut body).map_err(Fresh::Io)?;
        if body.len() as u64 != n {
            return Err(bad("body shorter than its content-length"));
        }
    } else {
        // No framing: the body runs to the end of the connection.
        r.read_to_end(&mut body).map_err(Fresh::Io)?;
        keep = false;
    }
    let response = Response {
        status,
        headers,
        body,
    };
    Ok((response, keep))
}

fn read_chunked(r: &mut impl BufRead, body: &mut Vec<u8>) -> std::io::Result<()> {
    let mut line = String::new();
    loop {
        line.clear();
        r.read_line(&mut line)?;
        let size = line.trim().split(';').next().unwrap_or("");
        let n = u64::from_str_radix(size, 16).map_err(std::io::Error::other)?;
        if n == 0 {
            // Trailers, up to the empty line.
            loop {
                line.clear();
                if r.read_line(&mut line)? == 0 || line.trim().is_empty() {
                    return Ok(());
                }
            }
        }
        let before = body.len();
        r.take(n).read_to_end(body)?;
        if (body.len() - before) as u64 != n {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        line.clear();
        r.read_line(&mut line)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_under_1password_com_is_allowed() {
        assert_eq!(
            allowed("https://my.1password.com/api/v1/auth?x=1"),
            Ok(Target {
                host: "my.1password.com".into(),
                port: 443,
                path: "/api/v1/auth?x=1".into()
            })
        );
        assert_eq!(allowed("https://A.B.1Password.com").unwrap().path, "/");
        assert_eq!(allowed("https://x.1password.com:8443/").unwrap().port, 8443);
        for url in [
            "http://my.1password.com/",
            "https://1password.com/",
            "https://.1password.com/",
            "https://evil.com/",
            "https://my.1password.com.evil.com/",
            "https://evil1password.com/",
            "https://my.1password.ca/",
            "https://user@my.1password.com/",
            "https://my.1password.com:x/",
            "ftp://my.1password.com/",
        ] {
            let e = allowed(url).unwrap_err();
            assert!(e.contains(url), "{e}");
        }
    }

    #[test]
    fn a_refused_url_is_never_sent() {
        let e = Http::new()
            .send("GET", "http://my.1password.com/", &Headers::new(), b"")
            .err()
            .unwrap();
        assert!(e.starts_with("refused http://my.1password.com/"), "{e}");
    }

    /// Each dial answers the next script, then the end of the connection;
    /// what every connection is sent is kept, in order.
    struct Script(std::cell::RefCell<Vec<&'static str>>, Sent);

    type Sent = std::rc::Rc<std::cell::RefCell<Vec<u8>>>;

    impl Dial for Script {
        type Conn = Answers;
        fn dial(&self, _: &Key) -> std::io::Result<Answers> {
            Ok(Answers(
                self.0.borrow_mut().remove(0).as_bytes(),
                self.1.clone(),
            ))
        }
    }

    /// Reads its answer; keeps whatever is written.
    struct Answers(&'static [u8], Sent);

    impl Read for Answers {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            self.0.read(b)
        }
    }

    impl Write for Answers {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.1.borrow_mut().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn scripted(answers: &[&'static str]) -> Http<Script> {
        Http {
            dial: Script(std::cell::RefCell::new(answers.to_vec()), Sent::default()),
            open: HashMap::new(),
        }
    }

    const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
    const URL: &str = "https://my.1password.com/";

    #[test]
    fn only_a_kept_connection_closed_unanswered_is_dialed_again() {
        // The kept connection is closed after its first answer: the second
        // request is sent again on a new one.
        let mut http = scripted(&[OK, OK, ""]);
        let h = Headers::new();
        for _ in 0..2 {
            assert_eq!(http.send("GET", URL, &h, b"").unwrap().body, b"ok");
        }
        assert_eq!(http.dial.0.borrow().len(), 1);
        // A new connection closed unanswered is not: the request may have
        // been done, so it fails, and the next script is left undialed.
        let mut http = scripted(&["", OK]);
        let e = http.send("POST", URL, &h, b"x").err().unwrap();
        assert!(e.starts_with("POST https://my.1password.com/: "), "{e}");
        assert_eq!(http.dial.0.borrow().len(), 1);
    }

    #[test]
    fn headers_are_sent_lowercased_without_the_ones_the_host_sets() {
        // Host, length and connection are the host's to set: a caller's
        // would contradict them.
        let mut http = scripted(&[OK]);
        let h: Headers = [
            ("Content-Type", "application/json"),
            ("Host", "evil.com"),
            ("Content-Length", "99"),
            ("CONNECTION", "close"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
        http.send("POST", URL, &h, b"{}").unwrap();
        assert_eq!(
            String::from_utf8(http.dial.1.take()).unwrap(),
            "POST / HTTP/1.1\r\nHost: my.1password.com\r\n\
             content-type: application/json\r\ncontent-length: 2\r\n\r\n{}"
        );
    }

    fn answer(raw: &str) -> (Response, bool) {
        match read_response(&mut raw.as_bytes()) {
            Ok(r) => r,
            Err(_) => panic!("unread"),
        }
    }

    #[test]
    fn answers_are_read_by_length_by_chunk_or_to_the_end() {
        let (r, keep) = answer(
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nSet-Cookie: a\r\nset-cookie: b\r\n\r\nhiEXTRA",
        );
        assert_eq!((r.status, r.body.as_slice(), keep), (200, &b"hi"[..], true));
        assert_eq!(r.headers["set-cookie"], "a,b");
        let (r, keep) = answer(
            "HTTP/1.1 429 Too Many\r\nTransfer-Encoding: chunked\r\n\r\n3;x\r\nabc\r\n2\r\nde\r\n0\r\nT: 1\r\n\r\n",
        );
        assert_eq!(
            (r.status, r.body.as_slice(), keep),
            (429, &b"abcde"[..], true)
        );
        let (r, keep) = answer("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nall");
        assert_eq!((r.body.as_slice(), keep), (&b"all"[..], false));
        let (r, keep) = answer("HTTP/1.1 204 No Content\r\n\r\n");
        assert_eq!((r.body.len(), keep), (0, true));
        // A 304 or a 1xx has no body, whatever its headers say.
        for head in ["304 Not Modified", "100 Continue"] {
            let (r, keep) = answer(&format!("HTTP/1.1 {head}\r\n\r\nNEXT"));
            assert_eq!((r.body.len(), keep), (0, true), "{head}");
        }
        assert!(matches!(read_response(&mut &b""[..]), Err(Fresh::Stale)));
        assert!(read_response(&mut &b"HTTP/1.1 200\r\nContent-Length: 9\r\n\r\nab"[..]).is_err());
    }
}
