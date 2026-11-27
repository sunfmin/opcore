//! The Core's HTTP: HTTP/1.1 over rustls with graviola's crypto (no C, ADR
//! 0001), to `https://*.1password.com` only. One kept-alive connection per
//! host, since a sign-in is several requests to the same one.
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::collections::HashMap;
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

pub struct Response {
    pub status: u16,
    /// Each header once, its name lowercased, repeated values joined by `,`.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

type Tls = StreamOwned<ClientConnection, TcpStream>;

pub struct Http {
    tls: Arc<ClientConfig>,
    open: HashMap<(String, u16), BufReader<Tls>>,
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
            tls: Arc::new(tls),
            open: HashMap::new(),
        }
    }

    /// Sends one request to an allowed URL and reads its whole answer. A
    /// kept connection the server has closed is opened again once.
    pub fn send(
        &mut self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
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
        match answer {
            Ok((r, keep)) => {
                if !keep || method == "HEAD" {
                    self.open.remove(&key);
                }
                Ok(r)
            }
            Err(Fresh::Stale) => {
                self.open.remove(&key);
                Err(fail(std::io::ErrorKind::UnexpectedEof.into()))
            }
            Err(Fresh::Io(e)) => {
                self.open.remove(&key);
                Err(fail(e))
            }
        }
    }

    fn exchange(
        &mut self,
        key: &(String, u16),
        head: &[u8],
        body: &[u8],
    ) -> Result<(Response, bool), Fresh> {
        if !self.open.contains_key(key) {
            let c = self.connect(key).map_err(Fresh::Io)?;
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

    fn connect(&self, (host, port): &(String, u16)) -> std::io::Result<Tls> {
        let name = ServerName::try_from(host.clone()).map_err(std::io::Error::other)?;
        let conn = ClientConnection::new(self.tls.clone(), name).map_err(std::io::Error::other)?;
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
    let mut headers: Vec<(String, String)> = Vec::new();
    loop {
        line.clear();
        r.read_line(&mut line).map_err(Fresh::Io)?;
        let l = line.trim_end_matches(['\r', '\n']);
        if l.is_empty() {
            break;
        }
        let (k, v) = l.split_once(':').ok_or_else(|| bad("header"))?;
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
        match headers.iter_mut().find(|(n, _)| *n == k) {
            Some((_, old)) => {
                old.push(',');
                old.push_str(v);
            }
            None => headers.push((k, v.to_string())),
        }
    }
    let header = |n: &str| {
        headers
            .iter()
            .find(|(k, _)| k == n)
            .map(|(_, v)| v.as_str())
    };
    let close = header("connection").is_some_and(|v| v.eq_ignore_ascii_case("close"));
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
        r.read_to_end(&mut body).map_err(Fresh::Io)?;
        return Ok((
            Response {
                status,
                headers,
                body,
            },
            false,
        ));
    }
    Ok((
        Response {
            status,
            headers,
            body,
        },
        !close,
    ))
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
            .send("GET", "http://my.1password.com/", &[], b"")
            .err()
            .unwrap();
        assert!(e.starts_with("refused http://my.1password.com/"), "{e}");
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
        assert_eq!(r.headers[1], ("set-cookie".into(), "a,b".into()));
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
        assert!(matches!(read_response(&mut &b""[..]), Err(Fresh::Stale)));
        assert!(read_response(&mut &b"HTTP/1.1 200\r\nContent-Length: 9\r\n\r\nab"[..]).is_err());
    }
}
