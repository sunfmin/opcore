//! The steps of contract.sh against a real vault, in one process (one
//! sign-in). Before each step it prints `step <name>` and waits for a line
//! on stdin, then prints `done <name> <ms> <what it checked>`, so the
//! script reads the Budget between steps. Any failed check exits 1.
//! It writes items tagged `opcore-contract` only, and deletes them.
use opcore::{Category, Client, FieldType, ItemField, ItemParams, ItemSection};
use std::io::BufRead;
use std::time::Instant;

const TAG: &str = "opcore-contract";

fn main() {
    let token = std::env::var("OP_SERVICE_ACCOUNT_TOKEN").expect("OP_SERVICE_ACCOUNT_TOKEN");
    let vault = std::env::args().nth(1).expect("the vault's title");
    let mut c = step("sign_in", || {
        let c = Client::sign_in(&token, &vault)?;
        Ok((c, "one init_client, one VaultsList".into()))
    });
    step("sweep", || {
        let left: Vec<String> = c.list(TAG)?.into_iter().map(|l| l.id).collect();
        c.delete_all(&left.iter().map(String::as_str).collect::<Vec<_>>())?;
        Ok(((), format!("{} left from an earlier run", left.len())))
    });
    let made = step("create_all(3)", || {
        let made = c.create_all(&[
            full(),
            plain("opcore-contract.b"),
            plain("opcore-contract.c"),
        ])?;
        check(
            made.len() == 3 && made[0].version == 1,
            "three items, version 1",
        )?;
        let ids: Vec<String> = made.iter().map(|i| i.id.clone()).collect();
        println!("made {}", ids.join(" "));
        Ok((ids, "3 items".into()))
    });
    let ids: Vec<&str> = made.iter().map(String::as_str).collect();
    step("list", || {
        let mut titles: Vec<String> = c.list(TAG)?.into_iter().map(|l| l.title).collect();
        titles.sort();
        let want = [
            "opcore-contract.a",
            "opcore-contract.b",
            "opcore-contract.c",
        ];
        check(titles == want, "the three titles")?;
        Ok(((), "3 listed".into()))
    });
    step("get_all", || {
        let items = c.get_all(&ids)?;
        let a = &items[0];
        let want = full();
        // The Core answers the fields sorted, and no section as `""`.
        let written = |f: &[ItemField]| -> Vec<_> {
            let mut f: Vec<_> = f
                .iter()
                .map(|f| {
                    (
                        f.id.clone(),
                        f.title.clone(),
                        f.section_id.clone().filter(|s| !s.is_empty()),
                        f.field_type,
                        f.value.clone(),
                    )
                })
                .collect();
            f.sort_by(|a, b| a.0.cmp(&b.0));
            f
        };
        if written(&a.fields) != written(&want.fields) {
            return Err(format!("check failed: the fields as written, got {:?}", a.fields).into());
        }
        check(a.notes == want.notes, "the notes as written")?;
        // The Core adds 1Password's unnamed section, of the fields in none.
        let named: Vec<_> = a
            .sections
            .iter()
            .filter(|s| !s.id.is_empty())
            .cloned()
            .collect();
        if named != want.sections {
            return Err(format!("check failed: the sections, got {:?}", a.sections).into());
        }
        Ok(((), "3 read, fields, sections and notes as written".into()))
    });
    step("edit", || {
        let mut t = plain("opcore-contract.b2");
        t.fields[0].value = "edited".into();
        let e = c.edit(ids[1], &t)?;
        check(
            e.title == "opcore-contract.b2" && e.version == 2,
            "the new title, version 2",
        )?;
        check(e.fields[0].value == "edited", "the new value")?;
        Ok(((), "version 2".into()))
    });
    step("archive_all(1)", || {
        c.archive_all(&ids[2..])?;
        Ok(((), "1 archived".into()))
    });
    step("delete_all(2)", || {
        c.delete_all(&ids[..2])?;
        Ok(((), "2 active deleted".into()))
    });
    // The Core refuses an archived item in a batch: delete_all takes it alone.
    step("delete_all(arch)", || {
        c.delete_all(&ids[2..])?;
        Ok(((), "1 archived deleted".into()))
    });
    step("list_again", || {
        let left = c.list(TAG)?;
        check(left.is_empty(), "nothing tagged opcore-contract")?;
        Ok(((), "0 listed".into()))
    });
}

/// An item with a section, a Text and a Concealed field, and notes.
fn full() -> ItemParams {
    ItemParams {
        category: Category::SecureNote,
        title: "opcore-contract.a".into(),
        sections: vec![ItemSection {
            id: "sec1".into(),
            title: "Section One".into(),
        }],
        fields: vec![
            field("user", "username", FieldType::Text, "contract-user", None),
            field(
                "pass",
                "password",
                FieldType::Concealed,
                "contract-secret",
                Some("sec1"),
            ),
        ],
        notes: "contract notes".into(),
        tags: vec![TAG.into()],
    }
}

fn plain(title: &str) -> ItemParams {
    ItemParams {
        title: title.into(),
        fields: vec![field("v", "value", FieldType::Concealed, "plain", None)],
        tags: vec![TAG.into()],
        ..Default::default()
    }
}

fn field(id: &str, title: &str, t: FieldType, value: &str, section: Option<&str>) -> ItemField {
    ItemField {
        id: id.into(),
        title: title.into(),
        section_id: section.map(Into::into),
        field_type: t,
        value: value.into(),
        ..Default::default()
    }
}

type Step<T> = Result<(T, String), Box<dyn std::error::Error>>;

fn check(ok: bool, what: &str) -> Result<(), Box<dyn std::error::Error>> {
    if ok {
        Ok(())
    } else {
        Err(format!("check failed: {what}").into())
    }
}

/// Waits for the script, runs `f` timed, and prints how it went.
fn step<T>(name: &str, f: impl FnOnce() -> Step<T>) -> T {
    println!("step {name}");
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).expect("stdin");
    let t = Instant::now();
    let r = f();
    let ms = t.elapsed().as_millis();
    match r {
        Ok((v, what)) => {
            println!("done {name} {ms} {what}");
            v
        }
        Err(e) => {
            println!("fail {name} {ms} {e}");
            std::process::exit(1);
        }
    }
}
