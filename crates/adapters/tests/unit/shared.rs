    use super::guarded;
    use crate::boundary::ReadBoundary;
    use crate::readers::jsonl::ReaderError;

    /// One panicking reader must not take the healthy file after it down, nor the repaired first file.
    #[test]
    fn a_panicking_reader_is_isolated_and_later_reads_go_on() {
        use crate::readers::jsonl::parse_jsonl;
        use std::io::Read;

        struct PanickingInput;
        impl Read for PanickingInput {
            fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
                panic!("synthetic reader failure")
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let first = tmp.path().join("first.jsonl");
        let second = tmp.path().join("second.jsonl");
        std::fs::write(&first, b"broken\n").unwrap();
        std::fs::write(&second, b"{\"ok\":true}\n").unwrap();
        let boundary = ReadBoundary::new(&[tmp.path().to_path_buf()]).unwrap();

        let panicked = guarded(|| parse_jsonl(PanickingInput));
        assert!(matches!(panicked, Err(ReaderError::Panic)));
        let healthy = guarded(|| boundary.read(&second).and_then(|bytes| parse_jsonl(&bytes.bytes[..])));
        assert!(matches!(healthy, Ok(Ok(_))), "a healthy file still reads after the panic");

        std::fs::write(&first, b"{\"repaired\":true}\n").unwrap();
        let repaired = guarded(|| boundary.read(&first).and_then(|bytes| parse_jsonl(&bytes.bytes[..])));
        assert!(matches!(&repaired, Ok(Ok(_))), "the repaired file reads: {repaired:?}");
    }
