//! Signs in with `OP_SERVICE_ACCOUNT_TOKEN`, prints on stderr the wall time of
//! loading the Core and of `init_client`, then runs each pair of arguments,
//! `<Method> <params JSON>`, and prints the Core's raw answer on stdout.
use opcore::core::{Core, Wasm, client_config, invocation};
use std::time::Instant;

fn main() {
    let token = std::env::var("OP_SERVICE_ACCOUNT_TOKEN").expect("OP_SERVICE_ACCOUNT_TOKEN");
    let t = Instant::now();
    let mut core = Wasm::new().expect("the Core loads");
    let load = t.elapsed();
    let t = Instant::now();
    let id: u64 = core
        .init_client(&client_config(&token))
        .expect("signed in")
        .parse()
        .expect("a client id");
    eprintln!(
        "load={}ms init_client={}ms",
        load.as_millis(),
        t.elapsed().as_millis()
    );
    let args: Vec<String> = std::env::args().skip(1).collect();
    for pair in args.chunks(2) {
        let params: serde_json::Value = serde_json::from_str(&pair[1]).expect("params JSON");
        let t = Instant::now();
        let r = core.invoke(&invocation(id, &pair[0], &params));
        eprintln!("{} {}ms", pair[0], t.elapsed().as_millis());
        match r {
            Ok(s) => println!("{s}"),
            Err(e) => println!("{e:?}"),
        }
    }
}
