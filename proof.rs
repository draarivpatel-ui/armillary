
fn proof_dir() -> std::path::PathBuf { std::env::var_os("PROOF_ROOT").unwrap().into() }

#[test]
fn make_on_main() {
    let base = proof_dir();
    for mode in ["whole", "steps", "gone", "late", "crash"] {
        let root = base.join(mode);
        let a = Archive::open(&root.with_extension("db")).unwrap();
        let all = convs();
        for c in &all {
            write_task(&root, c);
        }
        if mode == "steps" {
            scan(&a, &root, "cline");
        }
        for c in &all {
            if matches!(mode,"late"|"crash") {
                continued(&root, c, Some((10,5)));
            } else {
                write_session(&root, c);
            }
        }
        scan(&a,&root,"cline");
        let r = report(&a, mode, &all);
        assert_eq!((r.0,r.1),(8,49));
        if mode == "gone" { fs::remove_dir_all(root).unwrap(); }
    }
    let dir = base.join("cost");
    let a = std::sync::Arc::new(Archive::open(&dir.with_extension("db")).unwrap());
    let _guard = a.prioritize_import();
    let c = convs().remove(0);
    continued(&dir,&c,Some((10,5)));
    let batches = read(&dir,"cline");
    a.register_agent(&agent("cline")).unwrap();
    for i in 0..5000 {
        for mut b in batches.clone() {
            if i >= 500 && b.source.source_path.starts_with("tasks/") {continue}
            let name = format!("unit-{i}");
            b.source.source_path = b.source.source_path.replace("conv-a",&name);
            let n = &mut b.sessions[0];
            n.session.provenance = b.source.clone();
            n.session.id = stable_session_id(&b.source.store.id,&name);
            n.session.native_id = Some(name);
            for o in &mut n.session.usage.observations {o.event_id = stable_id("usage-summary",&[&n.session.id]);}
            for m in &mut n.messages {
                m.session_id = n.session.id.clone();
                m.id = normalized_message_id(&m.session_id,m.native_id.as_deref(),&b.source.key(),b.source.generation,m.seq);
            }
            assert!(a.import_batch(&b).unwrap().applied);
        }
    }
    println!("COST before {:?}",a.stats().unwrap());
    assert_eq!(a.stats().unwrap().sessions,5500);
}

#[test]
fn heal_on_branch() {
    let base = proof_dir();
    for mode in ["whole", "steps", "gone", "late"] {
        let root = base.join(mode);
        let a = Archive::open(&root.with_extension("db")).unwrap();
        assert_eq!(a.stats().unwrap().sessions,8);
        a.refresh_search(|| false).unwrap();
        let all=convs();
        check_one_document(&a,mode,&all);
        assert_eq!(a.stats().unwrap().messages,33);
        if mode=="late" {for c in &all {check_details(&a,c,(120,30));}}
        for _ in 0..2 {
            if mode!="gone" {scan(&a,&root,"cline");}
            a.refresh_search(|| false).unwrap();
            check_one_document(&a,mode,&all);
            assert!(a.recent_diagnostics(10).unwrap().is_empty());
        }
        println!("HEALED {mode} {:?}",a.stats().unwrap());
    }
    let db=base.join("cost.db");
    let now=std::time::Instant::now();
    let a=Archive::open(&db).unwrap();
    println!("COST open {:?}",now.elapsed());
    let now=std::time::Instant::now();
    let mut first=None;
    let mut calls=0;
    a.refresh_search(|| {calls+=1; if calls==3 {first=Some(now.elapsed());} false}).unwrap();
    println!("COST first {first:?} all {:?} after {:?}",now.elapsed(),a.stats().unwrap());
    assert_eq!(a.stats().unwrap().sessions,5000);
    drop(a);
    let now=std::time::Instant::now();
    let a=Archive::open(&db).unwrap();
    println!("COST reopen {:?}",now.elapsed());
    let now=std::time::Instant::now();
    a.refresh_search(|| false).unwrap();
    println!("COST second refresh {:?}",now.elapsed());
}

#[test]
fn downgrade() {
    for mode in ["whole","steps","gone","late"] {
        let root=proof_dir().join(mode);
        let a=Archive::open(&root.with_extension("db")).unwrap();
        let before=a.stats().unwrap();
        let data=|| a.sessions_query(&Default::default()).unwrap().items.into_iter().map(|s| {
            let messages=a.session_messages(&s.id).unwrap(); (s,messages)
        }).collect::<Vec<_>>();
        let original=data();
        if mode!="gone" {
            for b in read(&root,"cline") {
                let result=a.import_batch(&b);
                println!("DOWNGRADE {mode} {} {result:?}",b.source.source_path);
                match result {
                    Ok(out) => assert!(!out.applied),
                    Err(e) => assert!(e.to_string().contains("checkpoint replay changes accepted message")),
                }
            }
        }
        assert_eq!(data(),original);
        assert_eq!(a.stats().unwrap(),before);
        check_one_document(&a,mode,&convs());
    }
}

#[test]
fn reopen_after_downgrade() {
    for mode in ["whole","steps","gone","late"] {
        let root=proof_dir().join(mode);
        let a=Archive::open(&root.with_extension("db")).unwrap();
        if mode!="gone" {scan(&a,&root,"cline");}
        a.refresh_search(|| false).unwrap();
        check_one_document(&a,mode,&convs());
        assert_eq!(a.stats().unwrap().messages,33);
        if mode=="late" {for c in &convs(){check_details(&a,c,(120,30));}}
    }
}
