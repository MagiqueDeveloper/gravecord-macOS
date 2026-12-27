use tiny_skia::Pixmap;

use crate::{
    Layer,
    effects::{
        FillEffect, SimpleChokerEffect, SupportedLayerEffect, fill_effect_color,
        fill_effect_opacity, simple_choker_amount, supported_layer_effects,
    },
};

pub(super) fn apply_supported_layer_effects(pixmap: &mut Pixmap, layer: &Layer, frame: f32) {
    span_enter!(
        tracing::Level::TRACE,
        "apply_supported_layer_effects",
        frame = frame,
        layer = layer.name.as_str()
    );
    let Some(effects) = supported_layer_effects(layer) else {
        return;
    };

    for effect in effects {
        match effect {
            SupportedLayerEffect::Fill(fill) => apply_fill_effect(pixmap, &fill, frame),
            SupportedLayerEffect::SimpleChoker(choker) => {
                apply_simple_choker_effect(pixmap, &choker, frame);
            }
        }
    }
}

fn apply_fill_effect(pixmap: &mut Pixmap, effect: &FillEffect, frame: f32) {
    let Some(color) = fill_effect_color(effect, frame) else {
        return;
    };
    let Some(opacity) = fill_effect_opacity(effect, frame) else {
        return;
    };
    let factor = opacity * (f32::from(color[3]) / 255.0);
    if factor <= f32::EPSILON {
        return;
    }
    fill(pixmap, color, factor);
}

fn fill(pixmap: &mut Pixmap, color: [u8; 4], factor: f32) {
    // What each value of a channel becomes, worked out the first time it is met.
    let mut blended = [[None; 256]; 3];
    for pixel in pixmap.data_mut().as_chunks_mut::<4>().0 {
        if pixel[3] == 0 {
            continue;
        }

        for ((channel, target), blended) in pixel.iter_mut().zip(color).zip(&mut blended) {
            *channel = *blended[usize::from(*channel)]
                .get_or_insert_with(|| blend_fill_channel(*channel, target, factor));
        }
    }
}

fn blend_fill_channel(original: u8, target: u8, factor: f32) -> u8 {
    let original = f32::from(original);
    let target = f32::from(target);
    (target - original)
        .mul_add(factor.clamp(0.0, 1.0), original)
        .round() as u8
}

fn apply_simple_choker_effect(pixmap: &mut Pixmap, effect: &SimpleChokerEffect, frame: f32) {
    let Some(amount) = simple_choker_amount(effect, frame) else {
        return;
    };
    let rounded = amount.round();
    if !rounded.is_finite() || rounded.abs() > i32::MAX as f32 {
        return;
    }
    let radius = rounded as i32;
    if radius == 0 {
        return;
    }
    choke(pixmap, radius);
}

/// Gives every pixel the weakest alpha up to `radius` pixels away, or the strongest for a negative radius.
fn choke(pixmap: &mut Pixmap, radius: i32) {
    let (width, height) = (pixmap.width() as usize, pixmap.height() as usize);
    let reach = radius.unsigned_abs() as usize;
    let around = |at: usize, len: usize| at.saturating_sub(reach)..at.saturating_add(reach + 1).min(len);
    // First along the rows, then along the columns.
    let mut rows = Vec::with_capacity(width * height);
    for row in pixmap.data().as_chunks::<4>().0.chunks_exact(width) {
        rows.extend((0..width).map(|x| choked(radius, row[around(x, width)].iter().map(|pixel| pixel[3]))));
    }
    for (index, pixel) in pixmap.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (index % width, index / width);
        pixel[3] = choked(radius, around(y, height).map(|y| rows[y * width + x]));
    }
}

/// The weakest of the alphas, or the strongest to grow by a negative radius.
fn choked(radius: i32, alphas: impl Iterator<Item = u8>) -> u8 {
    if radius > 0 { alphas.min() } else { alphas.max() }.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture of random pixels, about a third of them clear.
    fn picture(random: &mut impl FnMut() -> u32, width: u32, height: u32) -> Pixmap {
        let mut pixmap = Pixmap::new(width, height).unwrap();
        for pixel in pixmap.data_mut().as_chunks_mut::<4>().0 {
            if !random().is_multiple_of(3) {
                *pixel = random().to_le_bytes();
            }
        }
        pixmap
    }

    fn random() -> impl FnMut() -> u32 {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        move || {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 32) as u32
        }
    }

    #[test]
    fn a_choked_picture_is_what_looking_around_every_pixel_gives() {
        let mut random = random();
        for (width, height) in [(1, 1), (1, 9), (9, 1), (7, 5), (16, 23)] {
            for radius in [-40, -3, -2, -1, 1, 2, 3, 40, i32::MAX, i32::MIN + 1] {
                let source = picture(&mut random, width, height);
                let mut expected = source.clone();
                for (index, pixel) in expected.data_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let (x, y) = (index as i64 % i64::from(width), index as i64 / i64::from(width));
                    let near = source.data().as_chunks::<4>().0.iter().enumerate().filter(|(index, _)| {
                        let (other_x, other_y) = (*index as i64 % i64::from(width), *index as i64 / i64::from(width));
                        (x - other_x).abs().max((y - other_y).abs()) <= i64::from(radius).abs()
                    });
                    let alphas = near.map(|(_, pixel)| pixel[3]);
                    pixel[3] = if radius > 0 { alphas.min() } else { alphas.max() }.unwrap();
                }
                let mut choked = source;
                choke(&mut choked, radius);
                assert!(choked == expected, "{width}x{height}, radius {radius}");
            }
        }
    }

    #[test]
    fn a_filled_picture_has_every_channel_blended_where_it_is_not_clear() {
        let mut random = random();
        for factor in [0.001, 0.25, 0.5, 0.999, 1.0, 1.7] {
            let source = picture(&mut random, 64, 64);
            let color = random().to_le_bytes();
            let mut filled = source.clone();
            fill(&mut filled, color, factor);
            for (new, old) in filled.data().as_chunks::<4>().0.iter().zip(source.data().as_chunks::<4>().0) {
                let mut expected = *old;
                if old[3] != 0 {
                    for channel in 0..3 {
                        expected[channel] = blend_fill_channel(old[channel], color[channel], factor);
                    }
                }
                assert_eq!(*new, expected);
            }
        }
    }
}
