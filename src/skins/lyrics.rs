//! 桌面歌词卡：封面占位 + 歌名/歌手/时间 + 进度条 + 三行歌词。
//!
//! 数据来自 [`crate::lyrics`]（复用 SmtcReader 的 state.txt/lyrics.tsv）；
//! 布局来自编译期静态表，长歌词由构建期 `max_chars` 截断，运行时零测量。

use super::draw_text;
use crate::canvas::Canvas;
use crate::design::{rects::lyrics as R, slots::lyrics as S};
use crate::layout::WidgetSnapshot;
use crate::theme;

pub fn draw(f: &mut dyn Canvas, _snap: &WidgetSnapshot, _size: (f32, f32)) {
    let v = crate::lyrics::snapshot();
    let l = &crate::precomp::LYRICS[crate::precomp::tier(f.scale())];

    f.fill_rounded(
        0.0,
        0.0,
        l.w,
        l.h,
        theme::CARD_RADIUS,
        theme::LYRICS_CARD_BG,
    );
    f.stroke_rounded(
        0.5,
        0.5,
        l.w - 1.0,
        l.h - 1.0,
        theme::CARD_RADIUS,
        theme::LYRICS_CARD_BORDER,
        1.0,
    );

    // 封面占位：蓝色玻璃方块 + 三根均衡器条（没有运行时图片解码）。
    let cover = l.rects[R::COVER];
    f.fill_rounded(
        cover.x,
        cover.y,
        cover.w,
        cover.h,
        10.0,
        [126, 203, 255, 52],
    );
    for (i, h) in [18.0f32, 30.0, 23.0].iter().enumerate() {
        let bw = 6.0;
        let bx = cover.x + 15.0 + i as f32 * 11.0;
        let by = cover.y + cover.h - 15.0 - h;
        f.fill_rounded(bx, by, bw, *h, 3.0, theme::LYRICS_ACCENT);
    }

    // 进度：先轨道（白 40），再按比例填充。位置在 y55，横跨封面底部（原皮肤同款）。
    let track = l.rects[R::PROGRESS];
    f.fill_rounded(
        track.x,
        track.y,
        track.w,
        track.h,
        track.h / 2.0,
        [255, 255, 255, 40],
    );
    if v.progress > 0.0 {
        let w = (track.w * v.progress).max(1.0);
        f.fill_rounded(
            track.x,
            track.y,
            w,
            track.h,
            track.h / 2.0,
            theme::LYRICS_ACCENT,
        );
    }

    draw_text(f, l.texts[S::TITLE], &v.title, theme::TEXT_BRIGHT);
    draw_text(f, l.texts[S::ARTIST], &v.artist, theme::TEXT_DIM);
    draw_text(f, l.texts[S::TIME], &v.time_label(), theme::TEXT_DIM);
    draw_text(f, l.texts[S::LINE1], &v.line1, theme::LYRICS_ACTIVE);
    draw_text(f, l.texts[S::LINE2], &v.line2, theme::TEXT_BODY);
    draw_text(f, l.texts[S::LINE3], &v.line3, theme::TEXT_DIM);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiled_lyrics_uses_six_slots_and_two_rects() {
        let l = &crate::precomp::LYRICS[0];
        assert_eq!(l.texts.len(), S::N);
        assert_eq!(l.rects.len(), R::N);
        // 歌词槽必须有截断上限
        assert!(l.texts[S::LINE1].max_chars > 0);
        assert!(l.texts[S::TITLE].max_chars > 0);
    }
}
