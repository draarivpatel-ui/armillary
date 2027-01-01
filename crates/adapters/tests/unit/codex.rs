    use super::*;

    const THREAD: &str = "01a2ccd1-0000-7000-8000-000000000001";

    fn rollout_text(words: &[&str]) -> String {
        let mut rows = vec![serde_json::json!({"type":"session_meta","payload":{"id":THREAD,"session_id":THREAD,"history_mode":"paginated"}}).to_string()];
        rows.extend(words.iter().map(|word| serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":word}}).to_string()));
        rows.join("\n") + "\n"
    }

    fn append_rollout_line(bytes: &str, word: &str) -> String {
        format!("{}{}\n", bytes, serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":word}}))
    }

    fn response_pair(visible: &str, response: &str) -> Vec<Value> {
        vec![
            serde_json::json!({"type":"event_msg","payload":{"type":"agent_message","message":visible}}),
            serde_json::json!({"type":"response_item","payload":{"type":"message","role":"assistant",
                "content":[{"type":"output_text","text":response}]}}),
        ]
    }

    #[test]
    fn hidden_markup_does_not_make_a_response_a_second_answer() {
        for (visible, response) in [
            ("done", "done<oai-mem-citation>memory source</oai-mem-citation>"),
            ("before\nafter", "before\n<proposed_plan>\n- step\n</proposed_plan>\nafter"),
            ("plain answer", "plain answer"),
        ] {
            let mut rows = response_pair(visible, response);
            project(&mut rows);
            assert_eq!(rows[1]["type"], "response_item", "{visible}: {rows:?}");
        }
        let mut rows = response_pair("visible", "another answer");
        project(&mut rows);
        assert_eq!(rows[1]["type"], "event_msg", "a different answer still stays");
    }

    #[test]
    fn a_response_with_only_hidden_markup_is_not_a_message_of_its_own() {
        for text in [
            "<oai-mem-citation>memory source</oai-mem-citation>",
            "<proposed_plan>\n- step\n</proposed_plan>",
        ] {
            let mut rows = vec![serde_json::json!({"type":"response_item","payload":{"type":"message","role":"assistant",
                "content":[{"type":"output_text","text":text}]}})];
            project(&mut rows);
            assert_eq!(rows[0]["type"], "response_item", "{text}: {rows:?}");
        }
    }

    #[test]
    fn only_a_readable_true_byte_extension_hides_a_copy() {
        let temp = tempfile::tempdir().unwrap();
        let short_path = temp.path().join(format!("rollout-2026-12-01T12-00-00-{THREAD}.jsonl"));
        let long_path = temp.path().join("archived_sessions").join(format!("rollout-2026-12-01T12-00-00-{THREAD}.jsonl"));
        std::fs::create_dir_all(long_path.parent().unwrap()).unwrap();
        let short = rollout_text(&["short"]);
        let long = append_rollout_line(&short, "long");
        std::fs::write(&short_path, &short).unwrap();
        std::fs::write(&long_path, &long).unwrap();
        let files = vec![short_path.clone(), long_path.clone()];
        let boundary = ReadBoundary::new(&[temp.path().to_path_buf()]).unwrap();
        let hidden = prefix_shadowed("codex-cli", &files, &boundary);
        assert_eq!(hidden, HashSet::from([short_path.clone()]));

        // A compressed copy can be the readable extension, too. The shorter plain copy is the one left out.
        let zst_path = temp.path().join(format!("rollout-2026-12-01T12-00-00-{THREAD}.jsonl.zst"));
        std::fs::write(&zst_path, zstd::encode_all(long.as_bytes(), 3).unwrap()).unwrap();
        let files = vec![short_path.clone(), zst_path.clone()];
        assert_eq!(prefix_shadowed("codex-cli", &files, &boundary), HashSet::from([short_path.clone()]));

        // A damaged extension is not proof: the intact shorter copy is still delivered.
        let files = vec![short_path.clone(), long_path.clone()];
        std::fs::write(&long_path, format!("{short}{{not json}}\n")).unwrap();
        assert!(prefix_shadowed("codex-cli", &files, &boundary).is_empty());

        // Equal bytes are not a true beginning. Both copies reach the archive.
        std::fs::write(&long_path, &short).unwrap();
        assert!(prefix_shadowed("codex-cli", &files, &boundary).is_empty());
    }

    #[test]
    fn divergent_copies_are_both_delivered() {
        let temp = tempfile::tempdir().unwrap();
        let one_path = temp.path().join(format!("rollout-2026-12-01T12-00-00-{THREAD}.jsonl"));
        let two_path = temp.path().join("archived_sessions").join(format!("rollout-2026-12-01T12-00-00-{THREAD}.jsonl"));
        std::fs::create_dir_all(two_path.parent().unwrap()).unwrap();
        let one = rollout_text(&["one"]);
        let two = one.replacen("one", "two", 1);
        std::fs::write(&one_path, one).unwrap();
        std::fs::write(&two_path, two).unwrap();
        let files = vec![one_path, two_path];
        let boundary = ReadBoundary::new(&[temp.path().to_path_buf()]).unwrap();
        assert!(prefix_shadowed("codex-cli", &files, &boundary).is_empty());
    }
