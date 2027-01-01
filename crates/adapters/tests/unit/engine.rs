    use super::*;
    use crate::env::{MockEnvironment, TargetOs};

    fn source(pattern: &str) -> HistorySourceDef {
        HistorySourceDef {
            id: None,
            format: "jsonl".into(),
            source_unit: None,
            paths: [("default".to_string(), vec![pattern.to_string()])].into_iter().collect(),
            fixture_paths: vec![],
            query: None,
            mapping: None,
            module: None,
        }
    }

    fn context(root: &Path) -> SourceContext {
        SourceContext {
            store: StoreIdentity::new("test", &root.to_string_lossy(), "default"),
            approved_roots: vec![root.to_path_buf()],
            installation_id: None,
            generation: 1,
            revision: 1,
        }
    }

    /// `<tmp>/real/home/.agent/projects/p/s.jsonl`, reached through `<tmp>/link -> <tmp>/real`.
    fn symlinked_home() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let real_home = base.join("real/home");
        let dir = real_home.join(".agent/projects/p");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("s.jsonl");
        std::fs::write(&file, "{}\n").unwrap();
        std::os::unix::fs::symlink(base.join("real"), base.join("link")).unwrap();
        (tmp, real_home, base.join("link/home"), file)
    }

    #[test]
    fn a_pattern_under_a_symlinked_home_matches_the_canonical_file() {
        let (_tmp, real_home, linked_home, file) = symlinked_home();
        let env = MockEnvironment::new(TargetOs::Macos, linked_home.to_str().unwrap());
        let ctx = context(&real_home.join(".agent"));
        for pattern in ["~/.agent/projects/**/*.jsonl", "~/.agent/projects/p/s.jsonl", "~/.agent/*/p/s.jsonl"] {
            assert!(
                matches_source(&source(pattern), &ctx, &env, &file).unwrap(),
                "{pattern} must match {} through a symlinked HOME",
                file.display()
            );
        }
        // A file outside the pattern still does not match.
        let other = real_home.join(".agent/other/s.jsonl");
        assert!(!matches_source(&source("~/.agent/projects/**/*.jsonl"), &ctx, &env, &other).unwrap());
    }

    #[test]
    fn a_pattern_whose_prefix_does_not_exist_is_left_as_given() {
        let missing = Path::new("/definitely/not/here/*.jsonl");
        assert_eq!(canonical_pattern(missing), missing);
    }
