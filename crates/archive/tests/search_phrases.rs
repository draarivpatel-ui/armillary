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

fn seqs(a: &Archive, query: &str) -> Vec<u32> {
    let mut found: Vec<u32> = a
        .search(query, &SearchFilter { limit: Some(100), ..Default::default() })
        .unwrap()
        .into_iter()
        .map(|h| h.seq)
        .collect();
    found.sort_unstable();
    found
}

#[test]
fn quoted_latin_words_are_one_phrase() {
    let a = imported(&[
        "the eclipse needle points home",
        "needle first and much later eclipse",
        "eclipse at one end and needle at the other",
    ]);
    assert_eq!(seqs(&a, "\"eclipse needle\""), vec![1]);
    assert_eq!(seqs(&a, "eclipse needle"), vec![1, 2, 3]);
}

#[test]
fn quoted_chinese_words_keep_their_order_and_closeness() {
    let a = imported(&[
        "早晨的天气报告说潮湿",
        "早晨的天气在很久以后报告说潮湿",
    ]);
    assert_eq!(seqs(&a, "\"天气 报告\""), vec![1]);
    assert_eq!(seqs(&a, "天气 报告"), vec![1, 2]);
}

#[test]
fn a_mixed_query_combines_plain_words_phrases_and_cjk() {
    let a = imported(&[
        "alpha fix eclipse needle 今天天气很好 omega",
        "alpha fix needle eclipse 今天天气很好 omega",
    ]);
    assert_eq!(seqs(&a, "alpha \"eclipse needle\" 天气"), vec![1]);
    assert_eq!(seqs(&a, "alpha eclipse needle 天气"), vec![1, 2]);
}

#[test]
fn doubled_quotes_mean_one_quote_and_an_open_quote_ends_at_the_query_end() {
    let a = imported(&[
        "say the eclipse needle now",
        "say the needle eclipse now",
    ]);
    assert_eq!(seqs(&a, "\"eclipse needle"), vec![1]);
    let quoted = imported(&["a quoted phrase", "a phrase quoted"]);
    assert_eq!(seqs(&quoted, "\"a \"\"quoted\"\" phrase\""), vec![1]);
}

#[test]
fn quotes_inside_a_piece_keep_their_old_tokenizing() {
    let a = imported(&[
        "foo bar together",
        "bar first and much later foo",
        "foobar as one word",
    ]);
    assert_eq!(seqs(&a, "foo\"bar\""), vec![1]);
}

#[test]
fn punctuation_and_operator_words_never_become_search_commands() {
    let a = imported(&[
        "the field:value exact",
        "the prefix* exact",
        "prefixlong exact",
        "the OR NEAR exact",
    ]);
    assert_eq!(seqs(&a, "\"field:value\""), vec![1]);
    assert_eq!(seqs(&a, "\"prefix*\""), vec![2]);
    assert_eq!(seqs(&a, "\"OR NEAR\""), vec![4]);
}

#[test]
fn a_sign_that_stands_alone_does_not_hide_the_words_beside_it() {
    let a = imported(&[
        "npm run build && npm test",
        "fix - login page",
        "done ✅ 今天天气很好 deploy",
        "other words",
    ]);
    assert_eq!(seqs(&a, "build && npm"), vec![1]);
    assert_eq!(seqs(&a, "- login"), vec![2]);
    assert_eq!(seqs(&a, "login -"), vec![2]);
    assert_eq!(seqs(&a, "done ✅ 天气"), vec![3]);
    assert_eq!(seqs(&a, "✅ 天气"), vec![3]);
    assert_eq!(seqs(&a, "&&"), Vec::<u32>::new());
    assert_eq!(seqs(&a, "- missing"), Vec::<u32>::new());
}
