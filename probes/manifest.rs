fn import_store(a:&Archive,home:&Path){
    use orrery_adapters::{engine::SourceContext,MockEnvironment,TargetOs};
    let root=home.join(".codex/sessions");
    let env=MockEnvironment::new(TargetOs::Macos,home.to_str().unwrap());
    let adapter=get_builtin_adapter("codex-cli").unwrap();
    a.register_agent(&common::agent("codex-cli")).unwrap();
    let context=SourceContext{store:StoreIdentity::new("codex-history",root.to_str().unwrap(),"synthetic"),
        approved_roots:vec![root,home.join(".codex/archived_sessions")],installation_id:None,generation:1,revision:1};
    let batches=AdapterEngine::source_batches(&adapter,&adapter.history_sources[0],&context,&env).unwrap();
    for b in batches {
        println!("production {} {:?} diagnostics {:?}",b.source.source_path,b.read_status,b.diagnostics);
        let result=a.import_batch(&b).unwrap();
        println!("applied {} reason {:?}",result.applied,result.reason);
    }
}
#[test]
fn compare_archived_alone_and_with_active_prefix(){
    let tmp=tempfile::tempdir().unwrap();
    let home=tmp.path().canonicalize().unwrap();
    let p=home.join(".codex");
    let h=first(&p);
    let rows=[h,visible(5,"new","next"),reply(6,"new","newanswer"),meter(7,2)];
    continuation(&p,"archived_sessions",&rows);
    let scan=||{
        let a=Archive::in_memory().unwrap();
        import_store(&a,&home);
        display(&a)
    };
    let only=scan();
    assert!(only.iter().any(|s|s=="newanswer"));
    continuation(&p,"sessions/2026/12/01",&rows[..2]);
    let both=scan();
    assert_eq!(both,only);
}
#[test]
fn repeat_control(){
    let mut results=vec![];
    for word in ["changed","retry"]{
        let tmp=tempfile::tempdir().unwrap();
        let p=tmp.path();
        let h=first(p);
        let new_prompt=line(5,"response_item",json!({"type":"message","role":"user","id":"q-new","turn_id":"new","content":[{"type":"input_text","text":word}],
          "internal_chat_message_metadata_passthrough":{"content_item_metadata":[{"provenance":{"type":"user"}}]}}));
        continuation(p,"sessions/2026/12/01",&[h,new_prompt,reply(6,"new","newanswer"),meter(7,2)]);
        let a=Archive::in_memory().unwrap();
        read(&a,"codex-cli",p,1);
        results.push(display(&a).contains(&word.to_string()));
    }
    assert_eq!(results,[true,true]);
}
