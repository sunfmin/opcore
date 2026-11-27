//! Signs in with `OP_SERVICE_ACCOUNT_TOKEN`, prints the wall time of loading the Core and of `init_client`,
//! then runs each argument, `<Method> <params JSON>`, and prints the Core's raw answer.
use opcore::core::{Core, Wasm};
use std::time::Instant;

fn main() {
    let token = std::env::var("OP_SERVICE_ACCOUNT_TOKEN").expect("OP_SERVICE_ACCOUNT_TOKEN");
    let t = Instant::now();
    let mut core = Wasm::new().expect("the Core loads");
    let load = t.elapsed();
    let config = serde_json::json!({
        "serviceAccountToken": token, "programmingLanguage": "Go", "sdkVersion": opcore::core::SDK_BUILD,
        "integrationName": "opcore", "integrationVersion": env!("CARGO_PKG_VERSION"),
        "requestLibraryName": "opcore", "requestLibraryVersion": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS, "osVersion": "0.0.0", "architecture": std::env::consts::ARCH, "account_name": null
    });
    let t = Instant::now();
    let id = core.init_client(&config.to_string()).expect("signed in");
    eprintln!(
        "load={}ms init_client={}ms",
        load.as_millis(),
        t.elapsed().as_millis()
    );
    let args: Vec<String> = std::env::args().skip(1).collect();
    for pair in args.chunks(2) {
        let params: serde_json::Value = serde_json::from_str(&pair[1]).unwrap();
        let inv = serde_json::json!({"invocation": {"clientId": id.parse::<u64>().unwrap(), "parameters": {"name": pair[0], "parameters": params}}});
        let t = Instant::now();
        let r = core.invoke(&inv.to_string());
        eprintln!("{} {}ms", pair[0], t.elapsed().as_millis());
        match r {
            Ok(s) => println!("{s}"),
            Err(e) => println!("{e:?}"),
        }
    }
}
