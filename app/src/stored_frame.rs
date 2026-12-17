use image::RgbaImage;

/// A lossless copy of a decoded animation or video frame. Compress
/// on the decoder worker and unpack only when that frame is painted.
pub(crate) enum StoredFrame {
    Plain(RgbaImage),
    Packed {
        width: u32,
        height: u32,
        bytes: Box<[u8]>,
    },
}

impl From<RgbaImage> for StoredFrame {
    fn from(image: RgbaImage) -> Self {
        Self::Plain(image)
    }
}

impl StoredFrame {
    pub(crate) fn pack(
        image: RgbaImage,
        compressor: &mut Option<zstd::bulk::Compressor<'_>>,
    ) -> Self {
        let raw = image.as_raw();
        if raw.len() >= 16 * 1024
            && let Some(compressor) = compressor
            && let Ok(bytes) = compressor.compress(raw)
            && bytes.len() <= raw.len() * 3 / 4
        {
            return Self::Packed {
                width: image.width(),
                height: image.height(),
                bytes: bytes.into_boxed_slice(),
            };
        }
        Self::Plain(image)
    }

    pub(crate) fn resident_bytes(&self) -> usize {
        match self {
            Self::Plain(frame) => frame.as_raw().len(),
            Self::Packed { bytes, .. } => bytes.len(),
        }
    }

    pub(crate) fn pixel_bytes(&self) -> usize {
        match self {
            Self::Plain(frame) => frame.as_raw().len(),
            Self::Packed { width, height, .. } => *width as usize * *height as usize * 4,
        }
    }

    pub(crate) fn height(&self) -> u32 {
        match self {
            Self::Plain(frame) => frame.height(),
            Self::Packed { height, .. } => *height,
        }
    }

    pub(crate) fn pixels(&self) -> Option<std::borrow::Cow<'_, RgbaImage>> {
        use std::borrow::Cow;
        match self {
            Self::Plain(frame) => Some(Cow::Borrowed(frame)),
            Self::Packed {
                width,
                height,
                bytes,
            } => {
                let raw = zstd::bulk::decompress(bytes, self.pixel_bytes()).ok()?;
                RgbaImage::from_raw(*width, *height, raw).map(Cow::Owned)
            }
        }
    }
}
