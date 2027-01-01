mod common;
use orrery_archive::*;
use orrery_adapters::{engine::AdapterEngine, get_builtin_adapter};
use serde_json::{json,Value};
use std::{fs,path::Path};

fn write(root:&Path, file:&str, rows:&[Value]) {
    let path=root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path,rows.iter().map(|r|format!("{r}\n")).collect::<String>()).unwrap();
}
fn ask(s:&str)->Value {
    json!({"sessionId":s,"uuid":format!("q-{s}"),"type":"user","timestamp":"2026-12-31T23:59:59.000Z","cwd":"/work/app","message":{"role":"user","content":format!("ask {s}")}})
}
fn answer(s:&str,id:&str,model:&str,usage:Value)->Value {
    json!({"sessionId":s,"uuid":id,"type":"assistant","timestamp":"2027-01-01T00:00:01.000Z","cwd":"/work/app","message":{"id":format!("msg-{id}"),"role":"assistant","model":model,"content":[{"type":"text","text":format!("reply {id}")}],"usage":usage}})
}
fn counts(i:u64,o:u64)->Value { json!({"input_tokens":i,"output_tokens":o}) }
fn fork(root:&Path) {
    let p=answer("parent","original","sonnet",counts(100,12));
    write(root,"projects/app/parent.jsonl",&[ask("parent"),p.clone()]);
    let mut q=ask("parent");
    let mut c=p;
    for row in [&mut q,&mut c] {
        row["sessionId"]=json!("fork");
        row["forkedFrom"]=json!({"sessionId":"parent","messageUuid":row["uuid"]});
    }
    write(root,"projects/app/fork.jsonl",&[q,c,ask("fork"),answer("fork","own","opus",counts(40,6))]);
}
fn read(a:&Archive,id:&str,root:&Path,rev:u64) {
    a.register_agent(&common::agent(id)).unwrap();
    let adapter=get_builtin_adapter(id).unwrap();
    for mut b in AdapterEngine::fixture_batches(&adapter,root).unwrap(){
        b.source.checkpoint.revision=rev;
        for n in &mut b.sessions { n.session.provenance=b.source.clone(); }
        let result=a.import_batch(&b).unwrap();
        println!("read {id} {} rev {rev} applied {} reason {:?}",b.source.source_path,result.applied,result.reason);
    }
}
fn db()->std::path::PathBuf {std::env::var_os("PROBE_DB").unwrap().into()}
