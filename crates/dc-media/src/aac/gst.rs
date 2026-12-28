//! AAC with SBR and Parametric Stereo on Linux, through whichever of GStreamer's decoders is installed: FFmpeg's
//! (`avdec_aac`, gst-libav), or Fraunhofer's (`fdkaacdec`) or `faad` from gst-plugins-bad.
//!
//! There is no pipeline and no thread: a packet pushed into the decoder's pad runs through it and the conversion to
//! float on the caller's thread, and what it gave is there when the push returns.

use super::{Config, Format};
use crate::{Error, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use std::sync::{Arc, Mutex, PoisonError};

/// In order of preference: `faad` rebuilds the second channel less well.
const DECODERS: [&str; 3] = ["avdec_aac", FRAUNHOFER, "faad"];
const FRAUNHOFER: &str = "fdkaacdec";

pub(super) struct Decoder {
    elements: Elements,
    format: Format,
    /// The samples of one packet.
    length: usize,
    /// How many samples the decoder is late, and how many of them are still to be dropped.
    late: usize,
    dropping: usize,
}

impl Decoder {
    /// Opens the first decoder that is installed and gives sound for the packet.
    pub(super) fn open(config: &Config, first: &[u8]) -> Result<Self> {
        gst::init().map_err(|_| Error::unavailable("GStreamer is unavailable"))?;
        let mut refused = Error::unavailable("AAC: no avdec_aac, fdkaacdec or faad");
        let mut stored = None;
        for name in DECODERS {
            if gst::ElementFactory::find(name).is_none() {
                continue;
            }
            match Self::open_with(name, config, first) {
                // Some distributions build Fraunhofer's without SBR.
                Ok(decoder) if name == FRAUNHOFER && decoder.format.rate <= config.rate => {
                    stored = Some(decoder);
                }
                Ok(decoder) => return Ok(decoder),
                Err(error) => refused = error,
            }
        }
        stored.ok_or(refused)
    }

    fn open_with(name: &'static str, config: &Config, first: &[u8]) -> Result<Self> {
        let mut trial = Elements::open(name, config)?;
        // `faad` gives nothing for the first packet it gets.
        for _ in 0..2 {
            let mut samples = Vec::new();
            if let Some(format) = trial.decode(first, &mut samples)?
                && !samples.is_empty()
            {
                let length = samples.len();
                // Fraunhofer's keeps a packet for its concealment and 15 ms for its limiter.
                let late = match name {
                    FRAUNHOFER => length + format.rate as usize * 15 / 1000 * format.channels,
                    _ => 0,
                };
                return Ok(Self {
                    elements: Elements::open(name, config)?,
                    format,
                    length,
                    late,
                    dropping: late,
                });
            }
        }
        Err(Error::failed(format!("AAC ({name}): no sound")))
    }

    pub(super) fn format(&self) -> Format {
        self.format
    }

    /// A packet that gives nothing is silent for its length, so that the ones after it stay where they belong.
    pub(super) fn decode(&mut self, packet: &[u8], samples: &mut Vec<f32>) -> Result<Format> {
        let before = samples.len();
        let mut format = self.elements.decode(packet, samples)?;
        if samples.len() == before {
            samples.resize(before + self.length, 0.);
            format = None;
        }
        let dropped = self.dropping.min(samples.len() - before);
        samples.drain(before..before + dropped);
        self.dropping -= dropped;
        Ok(format.unwrap_or(self.format))
    }

    /// The end that a late decoder never gives is silent.
    pub(super) fn finish(&mut self, samples: &mut Vec<f32>) -> Result<Format> {
        samples.resize(samples.len() + self.late - self.dropping, 0.);
        Ok(self.format)
    }
}

/// What came out of the elements since it was last taken.
#[derive(Default)]
struct Output {
    format: Option<Format>,
    samples: Vec<f32>,
}

struct Elements {
    name: &'static str,
    /// Feeds the decoder.
    input: gst::Pad,
    /// Takes what the conversion gives.
    end: gst::Pad,
    decoder: gst::Element,
    convert: gst::Element,
    output: Arc<Mutex<Output>>,
}

impl Drop for Elements {
    fn drop(&mut self) {
        let _ = self.input.set_active(false);
        for element in [&self.decoder, &self.convert] {
            let _ = element.set_state(gst::State::Null);
        }
        let _ = self.end.set_active(false);
    }
}

impl Elements {
    fn open(name: &'static str, config: &Config) -> Result<Self> {
        let unavailable = |what: &str| Error::unavailable(format!("AAC ({name}): {what}"));
        let make = |factory: &str| {
            gst::ElementFactory::make(factory)
                .build()
                .map_err(|_| unavailable(&format!("no {factory}")))
        };
        let (decoder, convert) = (make(name)?, make("audioconvert")?);
        let float = gst::Caps::builder("audio/x-raw")
            .field("format", "F32LE")
            .field("layout", "interleaved")
            .build();
        let template = gst::PadTemplate::new(
            "sink",
            gst::PadDirection::Sink,
            gst::PadPresence::Always,
            &float,
        )
        .map_err(|_| unavailable("no float output"))?;
        let output = Arc::new(Mutex::new(Output::default()));
        let (formats, samples) = (Arc::clone(&output), Arc::clone(&output));
        let end = gst::Pad::builder_from_template(&template)
            .event_function(move |pad, parent, event| {
                if let gst::EventView::Caps(caps) = event.view()
                    && let Some(format) = format_of(caps.caps())
                {
                    formats
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .format = Some(format);
                }
                gst::Pad::event_default(pad, parent, event)
            })
            .chain_function(move |_, _, buffer| {
                let map = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                let mut output = samples.lock().unwrap_or_else(PoisonError::into_inner);
                let bytes = map.as_slice().as_chunks::<4>().0;
                output
                    .samples
                    .extend(bytes.iter().map(|&bytes| f32::from_le_bytes(bytes)));
                Ok(gst::FlowSuccess::Ok)
            })
            .build();
        let input = gst::Pad::new(gst::PadDirection::Src);
        // Built before the pads are linked, so that a refusal on the way takes everything down again.
        let elements = Self {
            name,
            input,
            end,
            decoder,
            convert,
            output,
        };
        let link = |from: Option<gst::Pad>, to: Option<gst::Pad>| {
            from.zip(to)
                .and_then(|(from, to)| from.link(&to).ok())
                .ok_or_else(|| unavailable("did not link"))
        };
        let (decoder, convert) = (&elements.decoder, &elements.convert);
        link(Some(elements.input.clone()), decoder.static_pad("sink"))?;
        link(decoder.static_pad("src"), convert.static_pad("sink"))?;
        link(convert.static_pad("src"), Some(elements.end.clone()))?;
        elements
            .end
            .set_active(true)
            .map_err(|_| unavailable("did not start"))?;
        for element in [convert, decoder] {
            element
                .set_state(gst::State::Playing)
                .map_err(|_| unavailable("did not start"))?;
        }
        elements
            .input
            .set_active(true)
            .map_err(|_| unavailable("did not start"))?;
        let caps = gst::Caps::builder("audio/mpeg")
            .field("mpegversion", 4i32)
            .field("framed", true)
            .field("stream-format", "raw")
            .field("rate", config.rate as i32)
            .field("channels", config.channels as i32)
            .field(
                "codec_data",
                gst::Buffer::from_slice(config.specific.clone()),
            )
            .build();
        let segment = gst::FormattedSegment::<gst::ClockTime>::new();
        let taken = elements
            .input
            .push_event(gst::event::StreamStart::new("aac"))
            && elements.input.push_event(gst::event::Caps::new(&caps))
            && elements
                .input
                .push_event(gst::event::Segment::new(&segment));
        if !taken {
            return Err(unavailable("refused the format"));
        }
        Ok(elements)
    }

    fn decode(&mut self, packet: &[u8], samples: &mut Vec<f32>) -> Result<Option<Format>> {
        self.input
            .push(gst::Buffer::from_slice(packet.to_vec()))
            .map_err(|error| Error::failed(format!("AAC ({}): {error}", self.name)))?;
        let mut output = self.output.lock().unwrap_or_else(PoisonError::into_inner);
        samples.append(&mut output.samples);
        Ok(output.format)
    }
}

fn format_of(caps: &gst::CapsRef) -> Option<Format> {
    let structure = caps.structure(0)?;
    Some(Format {
        rate: u32::try_from(structure.get::<i32>("rate").ok()?).ok()?,
        channels: usize::try_from(structure.get::<i32>("channels").ok()?).ok()?,
    })
}
