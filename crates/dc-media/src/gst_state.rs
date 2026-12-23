//! Starting GStreamer pipelines on Linux.

use gstreamer as gst;
use gstreamer::prelude::*;

/// Sets `pipeline` playing, or back to `Null` when it cannot play. A failed start leaves elements part of the way up,
/// and dropping them there keeps what they opened: `pipewiresrc` gives its PipeWire connection back only on the way to
/// `Null`, and hands a kept one to the next source whose remote has the same descriptor number.
pub(crate) fn play(
    pipeline: &gst::Pipeline,
) -> Result<gst::StateChangeSuccess, gst::StateChangeError> {
    pipeline.set_state(gst::State::Playing).inspect_err(|_| {
        let _ = pipeline.set_state(gst::State::Null);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pipeline_that_cannot_play_goes_back_to_null() {
        gst::init().unwrap();
        // Opening the missing file fails on the way from Ready to Paused, where pipewiresrc fails too.
        let source = gst::ElementFactory::make("filesrc")
            .property("location", "/nonexistent/gravecord-capture")
            .build()
            .unwrap();
        let sink = gst::ElementFactory::make("fakesink").build().unwrap();
        let pipeline = gst::Pipeline::new();
        pipeline.add_many([&source, &sink]).unwrap();
        source.link(&sink).unwrap();

        assert!(play(&pipeline).is_err());
        assert_eq!(source.current_state(), gst::State::Null);
        assert_eq!(sink.current_state(), gst::State::Null);
        assert_eq!(pipeline.current_state(), gst::State::Null);
    }
}
