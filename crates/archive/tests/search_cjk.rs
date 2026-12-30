mod common;
use common::*;
use orrery_archive::*;

fn text(t: &str) -> ContentBlock {
    ContentBlock::Text { text: t.into() }
}

fn imported(texts: &[&str]) -> Archive {
    let a = archive();
    let mut b = batch(texts.len() as u32, 1, "p");
    for (m, t) in b.sessions[0].messages.iter_mut().zip(texts) {
        m.blocks = vec![text(t)];
    }
    a.import_batch(&b).unwrap();
    a
}

fn hits(a: &Archive, query: &str) -> usize {
    a.search(query, &SearchFilter { limit: Some(100), ..Default::default() }).unwrap().len()
}

fn plain(snippet: &str) -> String {
    snippet.chars().filter(|c| *c != HIT_START && *c != HIT_END).collect()
}

#[test]
fn words_inside_chinese_and_japanese_sentences_are_found() {
    let a = imported(&[
        "今天的休斯顿天气非常潮湿",
        "私は日本語を勉強しています",
        "东京今天也很安静",
    ]);
    for query in ["天气", "日本語", "东京", "今天的休斯顿天气非常潮湿"] {
        assert_eq!(hits(&a, query), 1, "{query}");
    }
    assert_eq!(hits(&a, "天"), 2, "one character finds every row that contains it");
    assert_eq!(hits(&a, "不在的词"), 0);
}

#[test]
fn thai_lao_khmer_and_burmese_words_inside_sentences_are_found() {
    let a = imported(&["กขคง", "ກຂຄງ", "កខគង", "ကခဂဃ"]);
    for (query, row) in [("ขค", 0), ("ຂຄ", 1), ("ខគ", 2), ("ခဂ", 3)] {
        let found = a.search(query, &SearchFilter::default()).unwrap();
        assert_eq!(found.len(), 1, "{query}");
        assert_eq!(found[0].seq as usize, row + 1);
    }
}

#[test]
fn snippets_hide_character_breaks_and_keep_the_visible_text() {
    let a = imported(&["😀 今天的休斯顿天气非常潮湿"]);
    let found = a.search("天气", &SearchFilter::default()).unwrap();
    assert_eq!(found.len(), 1);
    let shown = plain(&found[0].snippet);
    assert!(shown.contains("天气"), "{shown:?}");
    assert!(!shown.contains('\u{200b}'), "{shown:?}");
    assert!(found[0].snippet.contains(HIT_START));
}

#[test]
fn mixed_queries_and_halfwidth_and_fullwidth_kana_work() {
    let a = imported(&[
        "latin alpha 今天天气很好",
        "half ｶﾀｶﾅ end",
        "full カタカナ end",
    ]);
    for query in ["alpha 天气", "カ", "カタ", "ｶ", "ｶﾀ"] {
        assert_eq!(hits(&a, query), 1, "{query}");
    }
    assert_eq!(hits(&a, "alpha 日本語"), 0);
}

#[test]
fn an_archive_written_before_character_tokens_is_refreshed_without_losing_old_hits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive.db");
    let a = Archive::open(&path).unwrap();
    a.register_agent(&agent("test")).unwrap();
    let original = "东京 今天的休斯顿天气非常潮湿";
    let mut b = batch(1, 1, "p");
    b.sessions[0].messages[0].blocks = vec![text(original)];
    a.import_batch(&b).unwrap();
    a.refresh_search(|| false).unwrap();

    // This is the index shape v0.1.9 writes: one uninterrupted unicode61 token for the sentence.
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("UPDATE search_index SET text=?1", [original]).unwrap();
    db.execute("UPDATE search_rows SET text_version=4", []).unwrap();
    assert_eq!(hits(&a, "东京"), 1);
    assert_eq!(hits(&a, "天气"), 0);

    a.refresh_search(|| false).unwrap();
    assert_eq!(hits(&a, "东京"), 1);
    assert_eq!(hits(&a, "天气"), 1);
    assert_eq!(hits(&a, "今天的休斯顿天气非常潮湿"), 1);
    assert_eq!(a.schema_version().unwrap(), 5, "the archive schema stays openable by released builds");
    let done: i64 = db.query_row("SELECT count(*) FROM search_rows WHERE text_version=5", [], |r| r.get(0)).unwrap();
    assert_eq!(done, 1);
}
