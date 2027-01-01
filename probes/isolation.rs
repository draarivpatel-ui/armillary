#[test]
fn unrelated_chat_survives_damaged_meta_row(){
    use orrery_adapters::{engine::SourceContext,MockEnvironment,TargetOs};
    let tmp=tempfile::tempdir().unwrap();
    let home=tmp.path().canonicalize().unwrap();
    let root=home.join(".claude/projects");
    let env=MockEnvironment::new(TargetOs::Macos,home.to_str().unwrap());
    let a=Archive::in_memory().unwrap();
    let adapter=get_builtin_adapter("claude-code").unwrap();
    a.register_agent(&common::agent("claude-code")).unwrap();
    let context=SourceContext{store:StoreIdentity::new("claude-history",root.to_str().unwrap(),"synthetic"),
        approved_roots:vec![root.clone()],installation_id:None,generation:1,revision:1};
    write(&root,"app/a.jsonl",&[ask("a"),json!({"type":"user","sessionId":"a","uuid":"bad","isMeta":true,"message":"damaged"})]);
    write(&root,"other/b.jsonl",&[ask("b"),answer("b","good","sonnet",counts(100,12))]);
    AdapterEngine::source_batches_in_parts(&adapter,&adapter.history_sources[0],&context,&env,&|_|None,&mut |batches|{
        for b in batches{
            println!("delivered {} {:?}",b.source.source_path,b.read_status);
            if b.read_status==ReadStatus::Complete{a.import_batch(&b).unwrap();}
        }
        true
    }).unwrap();
    let healthy=stable_session_id(&context.store.id,"b");
    assert_eq!(a.session_message_count(&healthy).unwrap(),2);
}
