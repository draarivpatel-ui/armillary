const THREAD:&str="01a2ccd1-0000-7000-8000-000000000001";
const SECOND:&str="01a2ccd2-0000-7000-8000-000000000002";
fn line(pos:u64,kind:&str,body:Value)->Value {
    json!({"timestamp":format!("2026-12-01T12:00:{pos:02}.000Z"),"ordinal":pos,"type":kind,"payload":body})
}
fn header()->Value {
    line(0,"session_meta",json!({"id":THREAD,"session_id":THREAD,"cwd":"/blue","cli_version":"0.180.0","history_mode":"paginated"}))
}
fn visible(pos:u64,turn:&str,text:&str)->Value {
    line(pos,"event_msg",json!({"type":"item_completed","thread_id":THREAD,"turn_id":turn,
      "item":{"type":"UserMessage","id":format!("q-{turn}"),"content":[{"type":"text","text":text}]}}))
}
fn reply(pos:u64,turn:&str,text:&str)->Value {
    line(pos,"event_msg",json!({"type":"item_completed","thread_id":THREAD,"turn_id":turn,
      "item":{"type":"AgentMessage","id":format!("a-{turn}"),"content":[{"type":"Text","text":text}]}}))
}
fn meter(pos:u64,n:u64)->Value {
    line(pos,"event_msg",json!({"type":"token_count","info":{"total_token_usage":{"input_tokens":n*100,"cached_input_tokens":n*60,"output_tokens":n*20,"reasoning_output_tokens":n*8,"total_tokens":n*120}}}))
}
fn first(root:&Path)->Value {
    let mut rows=vec![header(),visible(1,"first","start"),reply(2,"first","ready"),meter(3,1)];
    let prefix:usize=rows.iter().map(|r|r.to_string().len()+1).sum();
    rows.extend([visible(4,"old","retry"),reply(5,"old","oldanswer"),meter(6,2)]);
    write(root,&format!("sessions/2026/12/01/rollout-2026-12-01T12-00-00-{THREAD}.jsonl"),&rows);
    let mut h=header();
    h["ordinal"]=json!(4);
    h["payload"]["history_base"]=json!({"thread_id":THREAD,"end_ordinal_exclusive":4,"end_byte_offset":prefix});
    h
}
fn continuation(root:&Path,folder:&str,rows:&[Value]){
    write(root,&format!("{folder}/rollout-2026-12-01T12-01-00-{THREAD}_{SECOND}.jsonl"),rows);
}
fn display(a:&Archive)->Vec<String>{
    let mut main=vec![];
    for s in a.sessions_query(&Default::default()).unwrap().items{
        let words:Vec<_>=a.session_messages(&s.id).unwrap().iter().flat_map(|m|&m.blocks)
        .filter_map(|b|if let ContentBlock::Text{text}=b {Some(text.clone())}else{None}).collect();
        println!("words {:?} {words:?} totals {:?}/{:?}",s.native_id,s.usage.input_tokens,s.usage.output_tokens);
        if s.native_id.as_deref()==Some(THREAD){main=words;}
    }
    main
}
#[test]
fn retry_after_rewind(){
    let tmp=tempfile::tempdir().unwrap();
    let p=tmp.path();
    let h=first(p);
    let new_prompt=line(5,"response_item",json!({"type":"message","role":"user","id":"q-new","turn_id":"new","content":[{"type":"input_text","text":"retry"}],
      "internal_chat_message_metadata_passthrough":{"content_item_metadata":[{"provenance":{"type":"user"}}]}}));
    continuation(p,"sessions/2026/12/01",&[h,new_prompt,reply(6,"new","newanswer"),meter(7,2)]);
    let a=Archive::in_memory().unwrap();
    read(&a,"codex-cli",p,1);
    assert_eq!(display(&a),["start","ready","retry","newanswer"]);
    assert_eq!(a.stats().unwrap().messages,6);
}
#[test]
fn shorter_active_continuation_and_full_archived_copy(){
    let tmp=tempfile::tempdir().unwrap();
    let p=tmp.path();
    let h=first(p);
    let rows=[h,visible(5,"new","next"),reply(6,"new","newanswer"),meter(7,2)];
    continuation(p,"sessions/2026/12/01",&rows[..2]);
    continuation(p,"archived_sessions",&rows);
    let a=Archive::in_memory().unwrap();
    read(&a,"codex-cli",p,1);
    assert!(display(&a).iter().any(|s|s=="newanswer"));
}
#[test]
fn continuation_appends_while_archive_exists(){
    let tmp=tempfile::tempdir().unwrap();
    let p=tmp.path();
    let h=first(p);
    let a=Archive::in_memory().unwrap();
    read(&a,"codex-cli",p,1);
    let rows=[h,visible(5,"new","next"),reply(6,"new","newanswer"),meter(7,2)];
    continuation(p,"sessions/2026/12/01",&rows[..2]);
    read(&a,"codex-cli",p,2);
    display(&a);
    continuation(p,"sessions/2026/12/01",&rows);
    read(&a,"codex-cli",p,3);
    read(&a,"codex-cli",p,3);
    assert_eq!(display(&a),["start","ready","next","newanswer"]);
    assert_eq!(a.stats().unwrap().messages,6);
    let s=a.sessions_query(&Default::default()).unwrap().items.into_iter().find(|s|s.native_id.as_deref()==Some(THREAD)).unwrap();
    assert_eq!((s.usage.input_tokens,s.usage.output_tokens),(Some(200),Some(40)));
}
#[test]
fn missing_one_delta_field(){
    let a=Archive::in_memory().unwrap();
    let tmp=tempfile::tempdir().unwrap();
    write(tmp.path(),"projects/app/chat.jsonl",&[ask("a"),answer("a","first","sonnet",counts(100,12)),answer("a","second","sonnet",json!({"input_tokens":40}))]);
    read(&a,"claude-code",tmp.path(),1);
    let s=&a.sessions_query(&Default::default()).unwrap().items[0];
    println!("second missing field {:?}/{:?}",s.usage.input_tokens,s.usage.output_tokens);
    assert_eq!(s.usage.output_tokens,None);
}
