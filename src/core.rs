//! The Core: 1Password's `core.wasm` (Go SDK v0.4.1), embedded and run in
//! wasmi, with the host functions it imports (ADR 0001). `Core` is the seam
//! the Client calls through; `Wasm` answers it with the real Core.
use crate::http::{Headers, Http};
use crate::kernel::Kernel;
use wasmi::{Caller, Engine, Error, Instance, Linker, Module, Store, TypedFunc};

/// The Core's bytes, uncompressed, as the SDK release ships them.
pub static CORE: &[u8] = include_bytes!("../core/core.wasm");
/// The one record of which Core this is: the sha256 of `CORE`.
pub const CORE_SHA256: &str = "23d115f4ac7519b48172df3e8615945572dbda7033d51b44c9490fd533ae0f23";
/// The SDK release `CORE` comes from.
pub const SDK_VERSION: &str = "v0.4.1";
/// The SDK version the Core is told it is talking to (the release's
/// `internal/release/version-build`).
pub const SDK_BUILD: &str = "0040102";
/// The most ids the Core takes in one batch call; it refuses a larger one
/// whole (measured, ADR 0001).
pub const BATCH_MOST: usize = 50;

/// The `init_client` input for a service account `token` (the SDK's
/// `ClientConfig`).
pub fn client_config(token: &str) -> String {
    serde_json::json!({
        "serviceAccountToken": token,
        "programmingLanguage": "Go",
        "sdkVersion": SDK_BUILD,
        "integrationName": "opcore",
        "integrationVersion": env!("CARGO_PKG_VERSION"),
        "requestLibraryName": "opcore",
        "requestLibraryVersion": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "osVersion": "0.0.0",
        "architecture": std::env::consts::ARCH,
        "account_name": null,
    })
    .to_string()
}

/// The `invoke` input calling `method` with `params` on client `id` (the
/// SDK's `InvokeConfig`).
pub fn invocation(id: u64, method: &str, params: &impl serde::Serialize) -> String {
    serde_json::json!({ "invocation": {
        "clientId": id,
        "parameters": { "name": method, "parameters": params },
    }})
    .to_string()
}

/// What a call into the Core gave instead of an answer.
#[derive(Debug, PartialEq)]
pub enum Failure {
    /// The Core's own error, as it set it: JSON `{"name", "message"}`.
    Error(String),
    /// The Core trapped, or a host function refused (a URL, a bad offset).
    Trap(String),
}

/// The Core's exports, each taking and answering JSON text.
pub trait Core {
    fn init_client(&mut self, config: &str) -> Result<String, Failure>;
    fn invoke(&mut self, invocation: &str) -> Result<String, Failure>;
    /// Frees the client `id` (its JSON) in the Core; nothing to answer.
    fn release_client(&mut self, id: &str);
}

/// The real Core, one instance in wasmi.
pub struct Wasm {
    store: Store<Host>,
    init_client: TypedFunc<(), i32>,
    invoke: TypedFunc<(), i32>,
    release_client: TypedFunc<(), i32>,
}

/// What the host functions keep: the call's kernel memory and the Core's HTTP.
struct Host {
    kernel: Kernel,
    http: Http,
    status: u16,
    headers: Headers,
}

impl Wasm {
    pub fn new() -> Result<Wasm, Failure> {
        Wasm::load().map_err(|e| Failure::Trap(e.to_string()))
    }

    fn load() -> Result<Wasm, Error> {
        let engine = Engine::default();
        let module = Module::new(&engine, CORE)?;
        let linker = linker(&engine)?;
        let host = Host {
            kernel: Kernel::new(b""),
            http: Http::new(),
            status: 0,
            headers: Headers::new(),
        };
        let mut store = Store::new(&engine, host);
        let instance: Instance = linker.instantiate_and_start(&mut store, &module)?;
        Ok(Wasm {
            init_client: instance.get_typed_func(&store, "init_client")?,
            invoke: instance.get_typed_func(&store, "invoke")?,
            release_client: instance.get_typed_func(&store, "release_client")?,
            store,
        })
    }

    fn call(&mut self, f: TypedFunc<(), i32>, input: &str) -> Result<String, Failure> {
        self.store.data_mut().kernel = Kernel::new(input.as_bytes());
        let rc = f.call(&mut self.store, ());
        let k = &mut self.store.data_mut().kernel;
        let text = |b: Vec<u8>| String::from_utf8_lossy(&b).into_owned();
        let bad = |e: crate::kernel::OutOfBounds| Failure::Trap(format!("bad offset {}", e.0));
        let rc = rc.map_err(|e| Failure::Trap(e.to_string()))?;
        if k.error != 0 || rc != 0 {
            let e = k.block(k.error).map_err(bad)?;
            return Err(Failure::Error(text(e)));
        }
        Ok(text(k.output().map_err(bad)?))
    }
}

impl Core for Wasm {
    fn init_client(&mut self, config: &str) -> Result<String, Failure> {
        self.call(self.init_client, config)
    }

    fn invoke(&mut self, invocation: &str) -> Result<String, Failure> {
        self.call(self.invoke, invocation)
    }

    fn release_client(&mut self, id: &str) {
        let _ = self.call(self.release_client, id);
    }
}

fn oob(e: crate::kernel::OutOfBounds) -> Error {
    Error::new(format!("the Core used offset {} outside every block", e.0))
}

/// The 16 extism kernel functions the Core imports, and 1Password's four.
fn linker(engine: &Engine) -> Result<Linker<Host>, Error> {
    type C<'a> = Caller<'a, Host>;
    let mut l = Linker::<Host>::new(engine);
    let e = "extism:host/env";
    l.func_wrap(e, "alloc", |mut c: C, n: i64| {
        c.data_mut().kernel.alloc(n as u64) as i64
    })?;
    l.func_wrap(e, "free", |mut c: C, o: i64| {
        c.data_mut().kernel.free(o as u64)
    })?;
    for name in ["length", "length_unsafe"] {
        l.func_wrap(e, name, |c: C, o: i64| {
            c.data().kernel.length(o as u64) as i64
        })?;
    }
    l.func_wrap(e, "load_u8", |mut c: C, o: i64| {
        c.data_mut()
            .kernel
            .load_u8(o as u64)
            .map(i32::from)
            .map_err(oob)
    })?;
    l.func_wrap(e, "load_u64", |mut c: C, o: i64| {
        c.data_mut()
            .kernel
            .load_u64(o as u64)
            .map(|v| v as i64)
            .map_err(oob)
    })?;
    l.func_wrap(e, "store_u8", |mut c: C, o: i64, v: i32| {
        c.data_mut().kernel.store_u8(o as u64, v as u8).map_err(oob)
    })?;
    l.func_wrap(e, "store_u64", |mut c: C, o: i64, v: i64| {
        c.data_mut()
            .kernel
            .store_u64(o as u64, v as u64)
            .map_err(oob)
    })?;
    l.func_wrap(e, "input_length", |c: C| c.data().kernel.input.len() as i64)?;
    l.func_wrap(e, "input_load_u8", |c: C, o: i64| {
        c.data()
            .kernel
            .input_load_u8(o as u64)
            .map(i32::from)
            .map_err(oob)
    })?;
    l.func_wrap(e, "input_load_u64", |c: C, o: i64| {
        c.data()
            .kernel
            .input_load_u64(o as u64)
            .map(|v| v as i64)
            .map_err(oob)
    })?;
    l.func_wrap(e, "output_set", |mut c: C, o: i64, n: i64| {
        c.data_mut().kernel.output = Some((o as u64, n as u64));
    })?;
    l.func_wrap(e, "error_set", |mut c: C, o: i64| {
        c.data_mut().kernel.error = o as u64
    })?;
    l.func_wrap(e, "http_request", |mut c: C, req: i64, body: i64| {
        http_request(c.data_mut(), req as u64, body as u64)
    })?;
    l.func_wrap(e, "http_status_code", |c: C| i32::from(c.data().status))?;
    l.func_wrap(e, "http_headers", |mut c: C| {
        let h = c.data_mut();
        let json = serde_json::to_vec(&h.headers).expect("a map of strings");
        h.kernel.alloc_bytes(&json) as i64
    })?;
    l.func_wrap(
        "op-extism-core",
        "random_fill_imported",
        |mut c: C, n: i32| {
            let mut b = vec![0u8; n as u32 as usize];
            graviola::random::fill(&mut b).map_err(|e| Error::new(format!("random: {e:?}")))?;
            Ok(c.data_mut().kernel.alloc_bytes(&b) as i64)
        },
    )?;
    for clock in ["op-now", "zxcvbn"] {
        l.func_wrap(clock, "unix_time_milliseconds_imported", |_: C| now_ms())?;
    }
    // The Go SDK answers the local zone's offset. opcore answers UTC: finding
    // the local zone needs the OS's zone database, and no item opcore reads
    // or writes carries a local time.
    l.func_wrap("op-time", "utc_offset_seconds", |_: C| 0i64)?;
    Ok(l)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// The request the Core hands `http_request`, as extism defines it.
#[derive(serde::Deserialize)]
struct Request {
    url: String,
    #[serde(default)]
    headers: Headers,
    #[serde(default)]
    method: String,
}

/// Sends the Core's request; the offset of the answer's body, 0 for none.
/// A refused URL, or a request that fails, traps the call, as extism does.
fn http_request(h: &mut Host, req: u64, body: u64) -> Result<i64, Error> {
    h.status = 0;
    h.headers.clear();
    let json = h.kernel.block(req).map_err(oob)?;
    h.kernel.free(req);
    let r: Request = serde_json::from_slice(&json)
        // Serde would quote the request, its headers among it: only its kind.
        .map_err(|e| {
            Error::new(format!(
                "the Core's HTTP request does not parse ({:?})",
                e.classify()
            ))
        })?;
    let body = if body == 0 {
        Vec::new()
    } else {
        h.kernel.block(body).map_err(oob)?
    };
    let method = if r.method.is_empty() {
        "GET".into()
    } else {
        r.method.to_ascii_uppercase()
    };
    let resp = h
        .http
        .send(&method, &r.url, &r.headers, &body)
        .map_err(Error::new)?;
    h.status = resp.status;
    h.headers = resp.headers;
    if resp.body.is_empty() {
        return Ok(0);
    }
    Ok(h.kernel.alloc_bytes(&resp.body) as i64)
}

/// A well-formed service account token signing in at `address`.
#[cfg(test)]
pub(crate) fn token_at(address: &str) -> String {
    let t = serde_json::json!({
        "signInAddress": address,
        "userAuth": {"method": "SRPg-4096", "alg": "PBES2g-HS256", "iterations": 1, "salt": "AAAAAAAAAAAAAAAAAAAAAA"},
        "email": "x@1passwordserviceaccounts.com",
        "srpX": "00000000000000000000000000000000000000000000000000000000000000ab",
        "muk": {"alg": "A256GCM", "ext": true, "k": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                "key_ops": ["decrypt", "encrypt"], "kty": "oct", "kid": "mp"},
        "secretKey": "A3-AAAAAA-AAAAAA-AAAAA-AAAAA-AAAAA-AAAAA",
        "throttleSecret": {"seed": "00000000000000000000000000000000000000000000000000000000000000ab",
                           "uuid": "AAAAAAAAAAAAAAAAAAAAAAAAAA"},
        "deviceUuid": "aaaaaaaaaaaaaaaaaaaaaaaaaa",
    });
    const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let bits: Vec<bool> = t
        .to_string()
        .bytes()
        .flat_map(|b| (0..8).rev().map(move |i| b >> i & 1 == 1))
        .collect();
    let six = bits.chunks(6).map(|c| {
        let v = c.iter().fold(0, |v, &b| v << 1 | usize::from(b));
        B64[v << (6 - c.len())] as char
    });
    format!("ops_{}", six.collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use graviola::hashing::{Hash, Sha256};

    #[test]
    fn the_embedded_core_is_the_pinned_one() {
        let hex: String = Sha256::hash(CORE)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(hex, CORE_SHA256);
    }

    #[test]
    fn the_core_is_told_the_unix_time_in_milliseconds() {
        // Sign-in signs with the time: the server refuses a clock far off.
        let since_epoch = |t: std::time::SystemTime| {
            t.duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
        };
        let before = since_epoch(std::time::SystemTime::now());
        let told = now_ms();
        let after = since_epoch(std::time::SystemTime::now());
        assert!(
            (before..=after).contains(&told),
            "{before} <= {told} <= {after}"
        );
    }

    #[test]
    fn the_host_answers_every_import_and_the_core_answers_and_refuses() {
        // Instantiating links every import: a missing or mistyped host
        // function fails here, with no network.
        let mut core = Wasm::new().expect("the Core loads");
        // A Core call that needs no client: its answer comes back through the
        // kernel's input and output.
        let out = core
            .invoke(r#"{"invocation":{"parameters":{"name":"ValidateSecretReference","parameters":{"secret_reference":"op://v/i/f"}}}}"#)
            .expect("answered");
        assert_eq!(out, "");
        let e = core
            .invoke(r#"{"invocation":{"parameters":{"name":"ValidateSecretReference","parameters":{"secret_reference":"nope"}}}}"#)
            .unwrap_err();
        assert!(
            matches!(e, Failure::Error(m) if m.contains("message")),
            "an invalid reference is the Core's error"
        );
        // The Core draws each letter of a password from the host's random
        // bytes, loaded from the kernel one by one: were they not the random
        // ones, every letter would be the same.
        let out = core
            .invoke(r#"{"invocation":{"parameters":{"name":"GeneratePassword","parameters":{"recipe":{"type":"Random","parameters":{"includeDigits":false,"includeSymbols":false,"length":20}}}}}}"#)
            .expect("a password");
        let out: serde_json::Value = serde_json::from_str(&out).unwrap();
        let password = out["password"].as_str().unwrap();
        assert_eq!(password.len(), 20);
        assert_ne!(password, password[..1].repeat(20));
        // A malformed token is refused at init, with no network.
        let e = core.init_client(&client_config("not-a-token")).unwrap_err();
        assert!(
            matches!(e, Failure::Error(m) if m.contains("message")),
            "a malformed token is the Core's error at init"
        );
    }
}
