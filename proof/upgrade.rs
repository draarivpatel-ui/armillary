mod common;
use orrery_adapters::{engine::AdapterEngine, get_builtin_adapter};
use orrery_archive::*;
use std::{fs, path::Path};

const H1: &str = "\n# aider chat started at 2026-12-30 10:00:01\n\n";
fn t(u: &str, a: &str) -> String { format!("#### {u}  \n\n{a}\n\n> Tokens: 1.0k sent, 100 received.  \n\n") }

/// What app/src-tauri/src/importer.rs does with one batch. `inode`: the file's identity.
fn read(db: &Archive, dir: &Path, text: &str, inode: u32) -> String {
    fs::write(dir.join(".aider.chat.history.md"), text).unwrap();
    let adapter = get_builtin_adapter("aider").unwrap();
    let mut b = AdapterEngine::fixture_batches(&adapter, dir).unwrap().pop().unwrap();
    b.source.file_identity = format!("inode:{inode}");
    let key = b.source.key();
    if let Some(old) = db.source_checkpoint(&key).unwrap() {
        let p = b.source.clone();
        let (c, o) = (&p.checkpoint, &old.checkpoint);
        if p.adapter_version == old.adapter_version && c.offset == o.offset && c.records == o.records && c.digest == o.digest && p.file_identity == old.file_identity {
            b.source.generation = old.generation;
            b.source.checkpoint.revision = o.revision;
        } else {
            let shorter = c.offset < o.offset || c.records < o.records;
            let rot = (p.file_identity != old.file_identity || shorter)
                && !(p.adapter_version != old.adapter_version && db.reading_holds_accepted(&key, old.generation, &b.sessions).unwrap());
            if rot { b.source.generation = old.generation + 1; b.source.checkpoint.revision = 1; }
            else { b.source.generation = old.generation; b.source.checkpoint.revision = o.revision + 1; }
        }
    }
    for s in &mut b.sessions {
        s.session.provenance = b.source.clone();
        for m in &mut s.messages {
            m.id = normalized_message_id(&s.session.id, None, &key, b.source.generation, m.seq);
        }
    }
    match db.import_batch(&b) { Ok(o) => format!("{}{}", o.reason.unwrap_or("ok".into()), if o.refused.is_empty() { "" } else { " REFUSED" }), Err(e) => format!("ERR {e}") }
}
fn words(m: &Message) -> String {
    m.blocks.iter().map(|b| match b { ContentBlock::Text { text } => text.clone(), ContentBlock::ToolCall { name, .. } => format!("<{name}>"), o => format!("{o:?}") }).collect::<Vec<_>>().join("+")
}
fn show(db: &Archive) -> Vec<String> {
    let mut v: Vec<_> = db.sessions_query(&Default::default()).unwrap().items.iter().map(|s| {
        let m = db.session_messages(&s.id).unwrap();
        let n = s.native_id.clone().unwrap_or_default();
        format!("{} in={:?} turns={} {:?}", &n[n.find('#').unwrap_or(0)..], s.usage.input_tokens, s.turns, m.iter().filter(|m| !words(m).starts_with("Tokens")).map(words).collect::<Vec<_>>())
    }).collect();
    v.sort();
    v
}
fn open(p: &Path) -> Archive { let db = Archive::open(p).unwrap(); db.register_agent(&common::agent("aider")).unwrap(); db }

fn cases() -> Vec<(&'static str, String)> {
    let edit = "I change it.\n\na.py\n```python\n<<<<<<< SEARCH\nold\n=======\nnew\n>>>>>>> REPLACE\n```\n\nDone.";
    let all = |mid: String| format!("{H1}> Aider v0.86.2  \n> Main model: gpt-5 with diff edit format  \n\n{}{mid}{}", t("first", "one"), t("last", "end"));
    vec![
        ("plain", all(t("q", "a"))),
        ("heading first in a middle answer", all(t("q", "# Title\n\nbody"))),
        ("heading first in the last answer", format!("{H1}{}{}", t("first", "one"), t("q", "# Title\n\nbody"))),
        ("answer is only a heading", all(t("q", "# Title"))),
        ("python answer starts with comment", all(t("q", "# run this\nprint(1)"))),
        ("user typed extra spaces", all(t("q   ", "a"))),
        ("user typed leading spaces", all(t("   q", "a"))),
        ("edit block", all(t("q", edit))),
        ("run and model", all(format!("{}{}", t("/run ls -la", "a"), t("/model gpt-5", "b")))),
        ("empty prompt", all("####   \n\nanswer\n\n".into())),
        ("multi line prompt", all("#### a  \n####   \n#### b  \n\nanswer\n\n".into())),
        ("multi line prompt empty first line", all("####   \n#### a  \n####   \n\nanswer\n\n".into())),
        ("windows line ends", all(t("q", edit)).replace('\n', "\r\n")),
        ("open fence then report", all(t("q", "```python\nprint(1)"))),
        ("tool warning lines", all("> Added a.py to the chat  \n> Warning: x  \n\n".into())),
    ]
}
fn checked(db: &Archive, dir: &Path, text: &str, inode: u32) {
    let status = read(db, dir, text, inode);
    assert!(status == "ok" || status == "replay", "{status}");
}
fn ids(db: &Archive) -> Vec<String> {
    db.sessions_query(&Default::default()).unwrap().items.into_iter().map(|s| s.id).collect()
}
fn rows(db: &Archive, id: &str) -> Vec<(String, Vec<ContentBlock>)> {
    db.session_messages(id).unwrap().into_iter().map(|m| (m.role, m.blocks)).collect()
}
fn one(root: &Path, i: usize, text: &str, write: bool) {
    let d = root.join(i.to_string());
    let f = tempfile::tempdir().unwrap();
    let dir = f.path();
    if write {
        fs::create_dir_all(&d).unwrap();
        for path in ["old.db","removed.db"] {
            let db = open(&d.join(path));
            checked(&db,dir,text,1);
            assert_eq!(ids(&db).len(),1);
            if path == "removed.db" {
                assert!(db.remove_session(&ids(&db)[0]).unwrap());
            } else {
                println!("writer {i} {:?}",show(&db));
            }
        }
        return;
    }
    let extra = |u,a| if text.contains('\r') { t(u,a).replace('\n',"\r\n") } else { t(u,a) };
    let grown = format!("{text}{}",extra("copper","violet"));
    let fork = format!("{text}{}",extra("hazel","vermilion"));
    let p = dir.join("a.db");
    fs::copy(d.join("removed.db"),&p).unwrap();
    {
        let db = open(&p);
        for x in [text,text,&grown] {
            checked(&db,dir,x,1);
            assert!(ids(&db).is_empty(),"removed chat came back");
        }
    }
    fs::copy(d.join("old.db"),&p).unwrap();
    let db = open(&p);
    let original = ids(&db);
    let id = &original[0];
    let before = rows(&db,id);
    checked(&db,dir,text,1);
    assert_eq!(ids(&db),original,"first import {:?}",show(&db));
    let fresh = rows(&db,id);
    assert!(fresh.len() >= before.len());
    let has = |r:&[(String,Vec<ContentBlock>)],role:&str,needle:&str| r.iter().any(|(who,b)| who==role && b.iter().any(|v| matches!(v,ContentBlock::Text{text} if text==needle)));
    assert!(has(&fresh,"user","first") && has(&fresh,"assistant","one"));
    match i {
        1|2 => assert!(has(&fresh,"assistant","# Title\n\nbody")),
        3 => assert!(has(&fresh,"assistant","# Title")),
        4 => assert!(has(&fresh,"assistant","# run this\nprint(1)")),
        5 => assert!(has(&fresh,"user","q   ")),
        6 => assert!(has(&fresh,"user","   q")),
        7|12 => assert!(format!("{fresh:?}").contains("a.py") && format!("{fresh:?}").contains("REPLACE")),
        8 => assert!(has(&fresh,"user","/run ls -la") && has(&fresh,"user","/model gpt-5")),
        9 => assert!(has(&fresh,"assistant","answer")),
        10 => assert!(has(&fresh,"user","a\n\nb")),
        11 => assert!(has(&fresh,"user","\na\n")),
        13 => assert!(has(&fresh,"assistant","```python\nprint(1)") && has(&fresh,"user","last")),
        14 => assert!(format!("{fresh:?}").contains("Warning: x")),
        _ => assert!(has(&fresh,"user","q") && has(&fresh,"assistant","a")),
    }
    drop(db);
    let db = open(&p);
    checked(&db,dir,text,1);
    assert_eq!(ids(&db),original);
    assert_eq!(rows(&db,id),fresh);
    checked(&db,dir,&grown,1);
    assert_eq!(ids(&db),original);
    let full = rows(&db,id);
    assert!(full.starts_with(&fresh) && has(&full,"user","copper") && has(&full,"assistant","violet"));
    checked(&db,dir,text,1);
    assert_eq!(ids(&db),original);
    assert_eq!(rows(&db,id),full);
    for _ in 0..2 {
        checked(&db,dir,&fork,1);
        assert_eq!(ids(&db).len(),2);
        assert_eq!(rows(&db,id),full);
        let second = ids(&db).into_iter().find(|k|k!=id).unwrap();
        let other = rows(&db,&second);
        assert!(other.starts_with(&fresh) && has(&other,"user","hazel") && has(&other,"assistant","vermilion"));
    }
    let second = ids(&db).into_iter().find(|k|k!=id).unwrap();
    assert!(db.remove_session(&second).unwrap());
    checked(&db,dir,&fork,1);
    assert_eq!(ids(&db),original);
    assert_eq!(rows(&db,id),full);
}

#[test]
fn both_writers() {
    let root = std::path::PathBuf::from(std::env::var("P").unwrap());
    let write = std::env::var("EXTRA").unwrap()=="write";
    let mut failed = Vec::new();
    for (i,(name,text)) in cases().into_iter().enumerate() {
        let ok = std::panic::catch_unwind(||one(&root,i,&text,write)).is_ok();
        println!("MATRIX {root:?} {i} {name} {ok}");
        if !ok {failed.push(i);}
    }
    assert!(failed.is_empty(), "failed shapes {failed:?}");
}

#[test]
fn same_lines_are_not_same_messages() {
    let mut failed = Vec::new();
    for (why,a,b) in [
        ("role","#### robin  \n\nred\n\n","#### robin  \n\n> red  \n\n#### later  \n\nnow\n\n"),
        ("fence","#### code  \n\n```python\nred\n```\n\n","#### code  \n\n```rust\nred\n```\n\n#### later  \n\nnow\n\n"),
        ("literal","#### robin  \n\n###\n\n","#### robin  \n\nnew reply\n\n"),
        ("split","#### robin  \n\na\nb\n\n","#### robin  \n\na\n\n#### b  \n\nreply\n\n"),
        ("cut masked by next chat","#### code  \n\nred\n```\n\n","#### code  \n\nred\n\n# aider chat started at 2026-12-30 10:00:02\n\n#### other  \n\nlong answer\n\n"),
    ] {
        let f = tempfile::tempdir().unwrap();
        let db = open(&f.path().join("z.db"));
        checked(&db,f.path(),&format!("{H1}{a}"),1);
        let id = &ids(&db)[0];
        let old = rows(&db,id);
        checked(&db,f.path(),&format!("{H1}{b}"),1);
        let kept = rows(&db,id) == old;
        println!("DISTINCT {why} kept={kept} {:?}",show(&db));
        if !kept || ids(&db).len()!=2 { failed.push(why); }
    }
    assert!(failed.is_empty(),"{failed:?}");
}

#[test]
fn upgrade_while_the_file_is_changing() {
    let root = std::path::PathBuf::from(std::env::var("P").unwrap());
    for (i,(name,text)) in cases().into_iter().enumerate() {
        for kind in ["replace", "cut then another chat", "rewrite"] {
            let d = tempfile::tempdir().unwrap();
            let path = d.path().join("x.db");
            fs::copy(root.join(i.to_string()).join("old.db"),&path).unwrap();
            let db = open(&path);
            let id = &ids(&db)[0];
            let old = rows(&db,id);
            let mut cut = text.split_once("one").unwrap().0.to_string();
            cut.push_str("one\n\n");
            let next = H1.replace("10:00:01","10:01:30");
            let long = t("other", &"words ".repeat(text.len()));
            let now = match kind {
                "replace" => text.clone(),
                "cut then another chat" => format!("{cut}{next}{long}"),
                _ => format!("{}{}",text.replacen("\none","\n> one",1),long),
            };
            for _ in 0..2 {
                checked(&db,d.path(),&now,if kind=="replace" {2} else {1});
                if kind!="replace" || db.get_session(id).unwrap().unwrap().provenance.generation != 1 || ids(&db).len()>1 {
                    assert_eq!(rows(&db,id),old,"old rows changed {name} {kind}");
                }
                if kind!="replace" { assert_eq!(ids(&db).len(),2,"{name} {kind}"); }
            }
            println!("EXTRA {root:?} {name} {kind} kept {}",ids(&db).len());
        }
    }
}
