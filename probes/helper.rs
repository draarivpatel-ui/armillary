#[test]
fn helper_and_revised_response(){
    let a=Archive::in_memory().unwrap();
    let tmp=tempfile::tempdir().unwrap();
    let id="gemini-cli";
    let def=get_builtin_adapter(id).unwrap();
    a.register_adapter_usage_rule(id,&def.adapter_version,def.children_count_own_usage).unwrap();
    let time="2026-12-01T12:00:00.000Z";
    let parent="12345678-1234-4123-8123-123456789abc";
    let child="87654321-1234-4123-8123-123456789abc";
    for (s,kind,path,n) in [(parent,"main",format!("tmp/abc/chats/session-2026-12-01T12-00-{parent}.jsonl"),100),(child,"subagent",format!("tmp/abc/chats/{parent}/{child}.jsonl"),30)]{
        let respond=|o:u64|json!({"id":"reply","timestamp":time,"type":"gemini","content":"done","tokens":{"input":n,"output":o,"cached":5,"thoughts":2,"tool":0,"total":n+o+2},"model":"gemini-3-pro"});
        write(tmp.path(),&path,&[json!({"sessionId":s,"projectHash":"abc","startTime":time,"lastUpdated":time,"kind":kind}),
            json!({"id":"ask","type":"user","timestamp":time,"content":[{"text":"count"}]}),respond(1),respond(8)]);
    }
    read(&a,id,tmp.path(),1);
    let r=a.usage_report(&Default::default()).unwrap();
    println!("gemini helper {r:?}");
    assert_eq!(r.sessions_with_usage,2);
    assert_eq!((r.rows[0].input_tokens,r.rows[0].output_tokens),(Some(130),Some(16)));
    assert_eq!(a.stats().unwrap().messages,4);
}
