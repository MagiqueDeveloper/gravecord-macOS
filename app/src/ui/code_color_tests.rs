//! The colours, lines and backgrounds of code blocks on a whole `Root`.
use super::jump::first_page_tests::{root, with_window};
use super::{Root, ansi_piece, hsla, token_piece};
use crate::inline::Position;
use dc_markdown::ansi;
use dc_markdown::highlight::Token;
use gpui::{
    AvailableSpace, Entity, FontStyle, FontWeight, VisualTestContext, font, point, px, size,
};

const KEY: (u64, u32) = (7, 1);

fn draw(root: &Entity<Root>, language: &str, code: &str, cx: &mut VisualTestContext) {
    let space = size(
        AvailableSpace::Definite(px(400.)),
        AvailableSpace::Definite(px(400.)),
    );
    cx.draw(point(px(0.), px(0.)), space, |_, cx| {
        root.read(cx).selectable_code(Some(language), code, KEY)
    });
}

#[test]
fn an_ansi_block_draws_and_selects_its_text_without_the_codes() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        let code = "\x1b[1;30;4mTest\x1b[0m one\n\x1b[31;47mtwo\n\x1b[0m";
        draw(&root, "ANSI", code, cx);
        root.update(cx, |root, _| {
            let mut selection = root.selection.borrow_mut();
            assert_eq!(selection.drawn_lines(KEY).unwrap(), ["Test one", "two"]);
            let at = |offset| Position { key: KEY, offset };
            selection.select_range(at(0), at(12));
            assert_eq!(selection.selected_blocks_text(), "Test one\ntwo");
        });
        // In another language the codes are text like any other.
        draw(&root, "nonsense", "\x1b[31mred", cx);
        root.update(cx, |root, _| {
            let selection = root.selection.borrow();
            assert_eq!(selection.drawn_lines(KEY).unwrap(), ["\x1b[31mred"]);
        });
    });
}

#[test]
fn the_styles_of_ansi_runs_reach_what_is_drawn() {
    let plain = hsla("--text-code");
    let code = "\x1b[1;3;4;9;31;44mx\x1b[0;38;2;1;2;3my\x1b[0mz";
    let runs = ansi::runs(code);
    let piece = |at: usize| ansi_piece(&font("x"), plain, runs[at].1, "x".to_owned());
    let styled = piece(0);
    assert_eq!(styled.color, hsla("--ansi-red"));
    assert_eq!(styled.highlight, Some(hsla("--ansi-blue")));
    assert_eq!(styled.font.weight, FontWeight::BOLD);
    assert_eq!(styled.font.style, FontStyle::Italic);
    assert!(styled.underline && styled.strike);
    assert_eq!(piece(1).color, gpui::rgb(0x01_02_03).into());
    let reset = piece(2);
    assert_eq!(reset.color, plain);
    assert_eq!(reset.highlight, None);
    assert!(!reset.underline && !reset.strike);
}

#[test]
fn a_changed_line_has_its_background_and_a_heading_is_bold() {
    let piece = |token| token_piece(&font("x"), None, token, "x".to_owned());
    let added = piece(Token::Addition);
    assert_eq!(added.color, hsla("--text-code-addition"));
    assert_eq!(added.highlight, Some(hsla("--background-code-addition")));
    let removed = piece(Token::Deletion);
    assert_eq!(removed.highlight, Some(hsla("--background-code-deletion")));
    assert_eq!(piece(Token::Heading).font.weight, FontWeight::BOLD);
    assert!(piece(Token::Link).underline);
    assert_eq!(piece(Token::String).highlight, None);
}

#[test]
fn a_code_block_in_a_quote_leaves_the_bar_in_one_piece() {
    let gaps = |source: &str| super::block_gaps(&dc_markdown::parse(source));
    let bars = |source: &str| super::quote_bars(&dc_markdown::parse(source));
    let split = "> a\n> ```x```\n> b\nc";
    assert_eq!(gaps(split), [4., 0., 0., 4.]);
    assert_eq!(
        bars(split)[..3],
        [(true, false), (false, false), (false, true)]
    );
    assert_eq!(gaps("> ```x```\na"), [4., 4.]);
    assert_eq!(bars("> ```x```\na")[0], (true, true));
    assert_eq!(gaps("a\n```x```\nb"), [0., 6., 0.]);
}

#[test]
fn code_in_a_hidden_spoiler_cannot_be_read() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        root.update(cx, |root, _| {
            for source in ["||`secret`||", "||```js\nsecret\n```||"] {
                let blocks = dc_markdown::parse(source);
                let spans = blocks
                    .iter()
                    .find_map(|block| match block {
                        dc_markdown::Block::Paragraph(spans) => Some(spans),
                        _ => None,
                    })
                    .unwrap();
                let hidden = spans.iter().filter(|span| span.text.contains("secret"));
                for span in hidden.clone() {
                    let piece = root.piece(span, hsla("--text-default"), 16., 400., 22.);
                    let hiding = piece.boxed.unwrap();
                    assert_eq!(hiding.background, piece.color, "{source}");
                    assert!(hiding.wrap, "{source}");
                }
                assert_eq!(hidden.count(), 1, "{source}");
            }
        });
    });
}
