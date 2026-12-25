//! 构建期生成的静态布局表（`build.rs` → `OUT_DIR/layout_gen.rs`）。
//!
//! 运行时只做两件事：按窗口缩放选档位（O(1) 三次比较）、按下标取槽位。
//! 这里没有任何布局计算/文字测量。

use crate::design::SCALES;

include!(concat!(env!("OUT_DIR"), "/layout_gen.rs"));

/// 选择与当前显示缩放最接近的预生成档位。
pub fn tier(scale: f32) -> usize {
    let mut best = 0;
    let mut best_d = f32::MAX;
    for (i, &s) in SCALES.iter().enumerate() {
        let d = (s - scale).abs();
        if d < best_d {
            best_d = d;
            best = i;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_picks_nearest_scale() {
        assert_eq!(tier(1.0), 0);
        assert_eq!(tier(0.9), 0);
        assert_eq!(tier(1.2), 1);
        assert_eq!(tier(1.5), 2);
        assert_eq!(tier(2.0), 2);
    }

    #[test]
    fn generated_tables_have_all_tiers() {
        assert_eq!(FRAGMENT.len(), SCALES.len());
        assert_eq!(SLEEP.len(), SCALES.len());
        assert_eq!(WEATHER.len(), SCALES.len());
        assert_eq!(STOCK.len(), SCALES.len());
        assert_eq!(LYRICS.len(), SCALES.len());
        assert_eq!(CLASH.len(), SCALES.len());
        // 今日碎片 56 格；文字槽位数量与设计稿一致。
        for t in FRAGMENT {
            assert_eq!(t.points.len(), 56);
            assert_eq!(t.texts.len(), crate::design::slots::fragment::N);
            assert!(t.cell_size > 0.0);
        }
        for t in WEATHER {
            assert_eq!(t.texts.len(), crate::design::slots::weather::N);
            assert_eq!(t.points.len(), 0);
            assert_eq!(t.lists.len(), 1);
            assert_eq!(t.lists[0].capacity, 3);
            assert_eq!(t.lists[0].text_count, 5);
        }
        for t in SLEEP {
            assert_eq!(t.texts.len(), crate::design::slots::sleep::N);
            assert_eq!(t.lists.len(), 1);
            assert_eq!(t.lists[0].capacity, 3);
            assert_eq!(t.lists[0].text_count, 3);
        }
        for t in STOCK {
            assert_eq!(t.texts.len(), crate::design::slots::stock::N);
        }
        for t in LYRICS {
            assert_eq!(t.texts.len(), crate::design::slots::lyrics::N);
            assert_eq!(t.rects.len(), crate::design::rects::lyrics::N);
        }
        for t in CLASH {
            assert_eq!(t.texts.len(), crate::design::slots::clash::N);
            assert_eq!(t.rects.len(), crate::design::rects::clash::N);
        }
    }
}
