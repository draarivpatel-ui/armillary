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
        ("append a chat before first import", all(t("q", "# Title\n\nbody"))),
        ("heading and edit", all(t("q",&format!("# Plan\n\n{edit}")))),
        ("open fence then add", all(format!("{}#### /add a.py  \n> Added a.py to the chat  \n\n", t("q", "```python\nprint(1)")))),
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
    let f = tempfile::tempdir().unwrap();
    let folder = f.path();
    let seed = root.join(format!("{i}.db"));
    if write {
        fs::create_dir_all(root).unwrap();
        let db=open(&seed);
        checked(&db,folder,text,1);
        assert_eq!(ids(&db).len(),1);
        println!("SEED {i} {:?}",show(&db));
        return;
    }
    let p = folder.join("test.db");
    fs::copy(&seed,&p).unwrap();
    let db=open(&p);
    let original=ids(&db).pop().unwrap();
    let old=rows(&db,&original);
    let old_usage=db.get_session(&original).unwrap().unwrap().usage;
    let duplicate=matches!(i,1|2|3|4|5|6|11|13|15|16|17);
    let extra=if i==15 {format!("{}{}",H1.replace("10:00:01","10:00:02"),t("neighbor","separate"))} else {String::new()};
    let at_upgrade=format!("{text}{extra}");
    let suffix=|u,a| if text.contains('\r') { t(u,a).replace('\n',"\r\n") } else {t(u,a)};
    let grown=format!("{text}{}{extra}",suffix("copper","violet"));
    let again=format!("{text}{}{}{extra}",suffix("copper","violet"),suffix("hazel","vermilion"));
    let family=|db:&Archive| {
        let mut result=Vec::new();
        for s in db.sessions_query(&Default::default()).unwrap().items {
            if s.native_id.as_deref().unwrap().contains("10:00:01") {result.push(s.id);}
            else {
                assert_eq!(i,15);
                let r=rows(db,&s.id);
                assert!(format!("{r:?}").contains("neighbor") && format!("{r:?}").contains("separate"));
            }
        }
        assert_eq!(ids(db).len(),result.len()+usize::from(i==15));
        result.sort();
        result
    };
    checked(&db,folder,&at_upgrade,1);
    let initial=family(&db);
    println!("FIRST {i} {:?}",show(&db));
    assert_eq!(initial.len(),if duplicate {2}else{1});
    assert!(initial.contains(&original));
    assert_eq!(rows(&db,&original),old);
    let latest=initial.iter().find(|k| *k!=&original).unwrap_or(&original).clone();
    let fresh=rows(&db,&latest);
    let has=|r:&[(String,Vec<ContentBlock>)],role:&str,value:&str| r.iter().any(|(who,b)|who==role && b.iter().any(|v|matches!(v,ContentBlock::Text{text} if text==value)));
    assert!(has(&fresh,"user","first") && has(&fresh,"assistant","one"));
    match i {
        1|2|15 => assert!(has(&fresh,"assistant","# Title\n\nbody")),
        3 => assert!(has(&fresh,"assistant","# Title")),
        4 => assert!(has(&fresh,"assistant","# run this\nprint(1)")),
        5 => assert!(has(&fresh,"user","q   ")),
        6 => assert!(has(&fresh,"user","   q")),
        7|12|16 => {
            assert!(format!("{fresh:?}").contains("a.py") && format!("{fresh:?}").contains("REPLACE"));
            if i==16 {assert!(has(&fresh,"assistant","# Plan\n\nI change it."));}
        }
        8 => assert!(has(&fresh,"user","/run ls -la") && has(&fresh,"user","/model gpt-5")),
        9 => assert!(has(&fresh,"assistant","answer")),
        10 => assert!(has(&fresh,"user","a\n\nb")),
        11 => assert!(has(&fresh,"user","\na\n")),
        13|17 => {
            assert!(has(&fresh,"assistant","```python\nprint(1)") && has(&fresh,"user","last"));
            if i==17 {assert!(has(&fresh,"user","/add a.py") && has(&fresh,"system","Added a.py to the chat"));}
        }
        14 => assert!(format!("{fresh:?}").contains("Warning: x")),
        _ => assert!(has(&fresh,"user","q") && has(&fresh,"assistant","a")),
    }
    if duplicate {
        let newer=db.get_session(&latest).unwrap().unwrap();
        assert_eq!(db.get_session(&original).unwrap().unwrap().usage,old_usage);
        assert!(old_usage.input_tokens.unwrap()>0 && newer.usage.input_tokens.unwrap()>0);
        println!("COUNTS {i} {:?} {:?}",old_usage.input_tokens,newer.usage.input_tokens);
    }
    drop(db);
    let db=open(&p);
    for _ in 0..2 {
        checked(&db,folder,&at_upgrade,1);
        assert_eq!(family(&db),initial);
        assert_eq!(rows(&db,&original),old);
        assert_eq!(rows(&db,&latest),fresh);
    }
    checked(&db,folder,&grown,1);
    let full=rows(&db,&latest);
    assert!(full.starts_with(&fresh) && has(&full,"user","copper") && has(&full,"assistant","violet"));
    for now in [&grown,&at_upgrade,&grown,&grown] {
        checked(&db,folder,now,1);
        assert_eq!(family(&db),initial);
        assert_eq!(rows(&db,&latest),full);
        if duplicate {assert_eq!(rows(&db,&original),old);}
    }
    if duplicate {
        assert!(db.remove_session(&original).unwrap());
        drop(db);
        let db=open(&p);
        for now in [&grown,&grown,&again,&again] {
            checked(&db,folder,now,1);
            assert_eq!(family(&db),[latest.clone()]);
            assert!(db.get_session(&original).unwrap().is_none() && db.session_removed(&original).unwrap());
            let kept=rows(&db,&latest);
            if now==&again {
                assert!(kept.starts_with(&full) && has(&kept,"user","hazel") && has(&kept,"assistant","vermilion"));
            } else {assert_eq!(kept,full);}
        }
        println!("REMOVED {root:?} {i} older gone, newer grew");
    }
}

#[test]
fn both_writers() {
    let root=std::path::PathBuf::from(std::env::var("P").unwrap());
    let write=std::env::var("EXTRA").unwrap()=="write";
    let mut failed=Vec::new();
    assert_eq!(cases().len(),18);
    for (i,(name,text)) in cases().into_iter().enumerate() {
        let ok=std::panic::catch_unwind(||one(&root,i,&text,write)).is_ok();
        println!("MATRIX {root:?} {write} {i} {name} {ok}");
        if !ok {failed.push(i);}
    }
    assert!(failed.is_empty(),"failed shapes {failed:?}");
}
