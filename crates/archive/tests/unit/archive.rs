    use super::*;

    #[test]
    fn a_panic_inside_the_archive_lock_stops_no_later_read() {
        let a = Archive::in_memory().unwrap();
        a.register_agent(&Agent {
            id: "test".into(),
            name: "test".into(),
            vendor: "Synthetic".into(),
            family: "other".into(),
            kind: "cli".into(),
        })
        .unwrap();
        let panicked = std::thread::scope(|s| {
            s.spawn(|| {
                let _conn = a.conn.lock().unwrap();
                panic!("a synthetic fault while the archive lock is held");
            })
            .join()
        });
        assert!(panicked.is_err() && a.conn.is_poisoned());

        assert_eq!(a.schema_version().unwrap(), schema::LATEST_VERSION);
        assert_eq!(a.agents().unwrap()[0].id, "test");
        assert_eq!(a.stats().unwrap().agents, 1);
        assert!(a.messages_page("missing", 1, 0).unwrap().items.is_empty());
        assert!(a.session_heads(&["missing"]).unwrap().is_empty());
        assert!(a.search("needle", &SearchFilter::default()).unwrap().is_empty());
    }

    #[test]
    fn a_fault_while_retaining_diagnostics_shows_no_half_finished_cleanup() {
        let a = Archive::in_memory().unwrap();
        {
            let mut conn = a.to_write();
            let tx = writing(&mut conn).unwrap();
            for message in ["first notice", "second notice"] {
                diagnostic(
                    &tx,
                    "test",
                    &ImportDiagnostic {
                        source_key: "gone".into(),
                        code: "stale".into(),
                        message: message.into(),
                        retryable: false,
                    },
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }
        assert_eq!(a.diagnostics("gone").unwrap().len(), 2);

        let calls = AtomicUsize::new(0);
        let was_read = |_: Option<&str>| {
            if calls.fetch_add(1, Ordering::SeqCst) == 1 {
                panic!("a synthetic fault while diagnostic retention holds the archive lock");
            }
            true
        };
        let panicked = std::thread::scope(|s| {
            s.spawn(|| {
                let _ = a.retain_diagnostics(&["stale"], &HashSet::new(), &was_read);
            })
            .join()
        });
        assert!(panicked.is_err() && a.conn.is_poisoned());

        assert_eq!(a.diagnostics("gone").unwrap().len(), 2);
        assert_eq!(a.recent_diagnostics(10).unwrap().len(), 2);
        assert_eq!(a.recent_diagnostics_keeping(1, &["stale"]).unwrap().len(), 2);
        assert_eq!(a.retain_diagnostics(&["stale"], &HashSet::new(), &|_| true).unwrap(), 2);
        assert!(a.diagnostics("gone").unwrap().is_empty());
    }
