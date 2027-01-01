#[test]
fn write_old() {
    let a=Archive::open(&db()).unwrap();
    let tmp=tempfile::tempdir().unwrap();
    fork(tmp.path());
    read(&a,"claude-code",tmp.path(),1);
    read(&a,"kimi-code-cli",&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kimi-code-cli"),1);
    for s in a.sessions_query(&Default::default()).unwrap().items {
        println!("old {:?} {} {:?} {:?} {:?} messages={}",s.native_id,s.provenance.adapter_version,s.model,s.usage.input_tokens,s.usage.output_tokens,a.session_message_count(&s.id).unwrap());
    }
    assert_eq!(a.stats().unwrap().sessions,3);
}
