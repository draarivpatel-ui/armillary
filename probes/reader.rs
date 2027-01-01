fn report(a:&Archive,id:&str)->UsageReport {
    a.usage_report(&SessionFilter{agent:Some(id.into()),..Default::default()}).unwrap()
}
#[test]
fn old_sources_absent(){
    let a=Archive::open(&db()).unwrap();
    assert_eq!(a.stats().unwrap().sessions,3);
    let k=report(&a,"kimi-code-cli");
    let c=report(&a,"claude-code");
    println!("before reread Kimi {k:?} Claude {c:?}");
    for s in a.sessions_query(&Default::default()).unwrap().items {
        println!("retained {:?} {} {:?}",s.native_id,s.provenance.adapter_version,s.usage.observations.iter().map(|o|(o.input_tokens,o.output_tokens)).collect::<Vec<_>>());
    }
    assert_eq!((k.sessions_with_usage,c.rows.iter().map(|r|r.input_tokens.unwrap()).sum::<u64>()<=140),(0,true));
}
#[test]
fn upgrade_with_files_then_remove(){
    let copy=db().with_extension("copy");
    fs::copy(db(),&copy).unwrap();
    let a=Archive::open(&copy).unwrap();
    let tmp=tempfile::tempdir().unwrap();
    fork(tmp.path());
    let reread=||{
        read(&a,"claude-code",tmp.path(),2);
        read(&a,"kimi-code-cli",&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kimi-code-cli"),2);
    };
    reread(); reread();
    println!("after reread {:?} {:?}",report(&a,"kimi-code-cli"),report(&a,"claude-code"));
    let s=a.sessions_query(&Default::default()).unwrap().items.into_iter().find(|s|s.native_id.as_deref()==Some("fork")).unwrap();
    assert_eq!(a.session_message_count(&s.id).unwrap(),4);
    assert!(a.remove_session(&s.id).unwrap());
    read(&a,"claude-code",tmp.path(),3);
    assert!(a.get_session(&s.id).unwrap().is_none());
    assert_eq!(report(&a,"claude-code").sessions_total,1);
    assert_eq!(report(&a,"kimi-code-cli").sessions_with_usage,0);
}
#[test]
fn fresh_fork_has_only_one_own_model() {
    let a=Archive::in_memory().unwrap();
    let tmp=tempfile::tempdir().unwrap();
    fork(tmp.path());
    read(&a,"claude-code",tmp.path(),1);
    let c=report(&a,"claude-code");
    println!("new fork {c:?}");
    assert_eq!(c.rows.iter().map(|r|r.input_tokens.unwrap()).sum::<u64>(),140);
    assert_eq!(c.rows.iter().find(|r|r.model.as_deref()==Some("opus")).and_then(|r|r.input_tokens),Some(40));
}
#[test]
fn partial_second_delta_is_not_complete(){
    let a=Archive::in_memory().unwrap();
    let tmp=tempfile::tempdir().unwrap();
    write(tmp.path(),"projects/app/chat.jsonl",&[ask("a"),answer("a","first","sonnet",counts(100,12)),answer("a","second","sonnet",json!({"input_tokens":40}))]);
    read(&a,"claude-code",tmp.path(),1);
    let c=report(&a,"claude-code");
    println!("partial {c:?}");
    assert_eq!(c.sessions_total,1);
    assert_eq!(c.sessions_with_usage,0);
}
#[test]
fn split_reply_append_and_midnight(){
    let a=Archive::in_memory().unwrap();
    let tmp=tempfile::tempdir().unwrap();
    let mut rows=vec![ask("a"),answer("a","first","sonnet",counts(100,1))];
    let path="projects/app/chat.jsonl";
    write(tmp.path(),path,&rows);
    read(&a,"claude-code",tmp.path(),1);
    let mut last=answer("a","second","sonnet",counts(100,12));
    last["message"]["id"]=json!("msg-first");
    last["message"]["usage"]["cache_read_input_tokens"]=json!(300);
    last["message"]["usage"]["cache_creation_input_tokens"]=json!(30);
    rows.push(last);
    write(tmp.path(),path,&rows);
    read(&a,"claude-code",tmp.path(),2);
    let c=report(&a,"claude-code");
    println!("split {c:?}");
    assert_eq!((c.rows[0].input_tokens,c.rows[0].output_tokens),(Some(100),Some(12)));
    assert_eq!(a.stats().unwrap().messages,3);
    // 2027-01-01T00:00:00Z. The chat belongs to its starting day.
    let f=SessionFilter{from:Some(1798761600000),..Default::default()};
    assert_eq!(a.usage_report(&f).unwrap().sessions_total,0);
}
