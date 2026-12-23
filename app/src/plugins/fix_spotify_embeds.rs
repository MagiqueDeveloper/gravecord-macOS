//! FixSpotifyEmbeds (`Vencord/src/plugins/fixSpotifyEmbeds.desktop/native.ts`):
//! a volume for the players of Spotify links.

/// Clamps `volume_percent` to `[0.0, 100.0]` and returns normalized `0.0..=1.0`.
pub(crate) fn normalized_volume(volume_percent: f64) -> f64 {
    if !volume_percent.is_finite() {
        return 0.1;
    }
    (volume_percent / 100.0).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_normalizes_and_clamps_bounds() {
        assert!((normalized_volume(10.0) - 0.1).abs() < 1e-6);
        assert!((normalized_volume(-5.0) - 0.0).abs() < 1e-6);
        assert!((normalized_volume(250.0) - 1.0).abs() < 1e-6);
        assert!((normalized_volume(f64::NAN) - 0.1).abs() < 1e-6);
    }
}
