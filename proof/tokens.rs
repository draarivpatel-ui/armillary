#[test]
fn counts_both_readings_then_only_the_remaining_one() {
    let root=std::path::PathBuf::from(std::env::var("P").unwrap());
    let text=&cases()[1].1;
    let dir=tempfile::tempdir().unwrap();
    let path=dir.path().join("usage.db");
    fs::copy(root.join("1.db"),&path).unwrap();
    let db=open(&path);
    let original=ids(&db)[0].clone();
    let totals=|| {
        let report=db.usage_report(&UsageFilter::default()).unwrap();
        assert_eq!(report.sessions_total,report.sessions_with_usage);
        assert_eq!(report.rows.len(),1);
        let row=&report.rows[0];
        assert!(row.approximate);
        (row.sessions,row.input_tokens.unwrap(),row.output_tokens.unwrap())
    };
    // Three token lines of 1,000 in and 100 out in the invented original.
    assert_eq!(totals(),(1,3000,300));
    for _ in 0..2 {
        checked(&db,dir.path(),text,1);
        assert_eq!(totals(),(2,6000,600));
    }
    assert!(db.remove_session(&original).unwrap());
    checked(&db,dir.path(),text,1);
    assert_eq!(totals(),(1,3000,300));
    println!("ALMANAC {root:?} 3000/300 to 6000/600 to 3000/300");
}
