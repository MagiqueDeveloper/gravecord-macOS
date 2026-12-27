//! AVIF file-type detection shared by native decoding and proxy fallback.

fn brands(bytes: &[u8]) -> Option<impl Iterator<Item = &[u8]>> {
    if bytes.get(4..8)? != b"ftyp" {
        return None;
    }
    let size = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?);
    let (header, size) = if size == 1 {
        let size = u64::from_be_bytes(bytes.get(8..16)?.try_into().ok()?);
        (16, usize::try_from(size).ok()?)
    } else {
        (8, size as usize)
    };
    // Real file-type boxes hold only a handful of brands. Keep this scan cheap on the UI thread.
    let contents = bytes.get(header..size.min(4096))?;
    let major = contents.get(..4)?;
    let compatible = contents
        .get(8..)?
        .as_chunks::<4>()
        .0
        .iter()
        .map(<[u8; 4]>::as_slice);
    Some(std::iter::once(major).chain(compatible))
}

pub(crate) fn is_avif(bytes: &[u8]) -> bool {
    brands(bytes).is_some_and(|mut brands| brands.any(|brand| matches!(brand, b"avif" | b"avis")))
}

#[cfg(target_os = "macos")]
pub(crate) fn is_animated(bytes: &[u8]) -> bool {
    brands(bytes).is_some_and(|mut brands| brands.any(|brand| brand == b"avis"))
}
