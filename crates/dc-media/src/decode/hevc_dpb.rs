//! The decoded picture buffer of HEVC (ITU-T H.265 clauses 8.1.3, 8.3 and C.5.2): order counts, reference picture sets
//! and output order. It knows surfaces only by their number, so everything in here runs without a graphics card.

use super::MAX_PICTURE_PIXELS;
use super::hevc_syntax::{NalHeader, Pps, SliceHeader, Sps, slice_pps_id};
use crate::{Error, Result};
use std::rc::Rc;

/// `MaxLumaPs` of level 6.2, from which A.4.2 derives how many pictures of a size a stream may keep.
const MAX_LUMA_PICTURE: u64 = 35_651_584;
/// The most pictures one picture may refer to (`NumPocTotalCurr`).
const MAX_CURRENT_REFERENCES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Marking {
    Unused,
    ShortTerm,
    LongTerm,
}

#[derive(Debug)]
struct Frame {
    surface: usize,
    poc: i32,
    marking: Marking,
    /// The presentation time of a picture that still has to be shown.
    pending: Option<i64>,
    /// Pictures decoded after this one that are shown before it.
    latency: u32,
}

/// A decoded picture due for display: its surface and its presentation time.
pub(super) type Output = (usize, i64);

/// One reference picture as the decoder is told about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Reference {
    pub surface: usize,
    pub poc: i32,
    pub long_term: bool,
}

/// Everything a picture needs to be decoded.
#[derive(Debug)]
pub(super) struct PicturePlan {
    pub header: NalHeader,
    pub sps: Rc<Sps>,
    pub pps: Rc<Pps>,
    pub slice: SliceHeader,
    pub surface: usize,
    pub poc: i32,
    /// All pictures kept for reference, those the current picture uses first.
    pub references: Vec<Reference>,
    /// `RefPicSetStCurrBefore`, `RefPicSetStCurrAfter` and `RefPicSetLtCurr` as indices into `references`.
    pub before: Vec<u8>,
    pub after: Vec<u8>,
    pub long_term: Vec<u8>,
    /// Missing references: a surface to fill, and the one with the closest picture to fill it from.
    pub fills: Vec<(usize, usize)>,
}

/// What to do with the picture a slice starts.
#[derive(Debug)]
pub(super) enum Step {
    /// The picture refers to pictures before the point where decoding began.
    Skip,
    Decode {
        /// Pictures to show before `plan` reuses their surfaces.
        output: Vec<Output>,
        /// A new coded video sequence: no surface holds anything that is still needed.
        new_sequence: bool,
        plan: Box<PicturePlan>,
    },
}

pub(super) struct PictureBuffer {
    sps: [Option<Rc<Sps>>; 16],
    pps: [Option<Rc<Pps>>; 64],
    active: Option<Rc<Sps>>,
    frames: Vec<Frame>,
    /// The next picture starts a coded video sequence: at the beginning, after a seek or an end of sequence unit.
    start: bool,
    /// `NoRaslOutputFlag` of the last random access picture.
    skip_leading: bool,
    /// Order count of `prevTid0Pic`.
    previous_poc: i32,
    /// Show every picture as soon as it is decoded, for live video.
    immediate: bool,
}

/// Pictures the stream may keep, the current one included.
fn buffer_size(sps: &Sps) -> usize {
    let picture = u64::from(sps.width) * u64::from(sps.height);
    let limit = if picture <= MAX_LUMA_PICTURE / 4 {
        16
    } else if picture <= MAX_LUMA_PICTURE / 2 {
        12
    } else if picture <= MAX_LUMA_PICTURE * 3 / 4 {
        8
    } else {
        6
    };
    usize::from(sps.max_dec_pic_buffering).min(limit)
}

/// Surfaces to decode the sequence with: one more than the stream keeps, for a reference that has to be made up.
pub(super) fn surface_count(sps: &Sps) -> usize {
    buffer_size(sps) + 1
}

/// Whether the graphics card's Main or Main 10 decoder can take the sequence.
pub(super) fn check_supported(sps: &Sps) -> Result<()> {
    if !sps.main_profile
        || sps.chroma_format_idc != 1
        || sps.luma_depth != sps.chroma_depth
        || !matches!(sps.luma_depth, 8 | 10)
    {
        return Err(Error::Unsupported(
            "HEVC outside the Main and Main 10 profiles",
        ));
    }
    if sps.width as usize * sps.height as usize > MAX_PICTURE_PIXELS {
        return Err(Error::Unsupported("HEVC picture size"));
    }
    Ok(())
}

impl PictureBuffer {
    pub(super) fn new(immediate: bool) -> Self {
        Self {
            sps: std::array::from_fn(|_| None),
            pps: std::array::from_fn(|_| None),
            active: None,
            frames: Vec::new(),
            start: true,
            skip_leading: true,
            previous_poc: 0,
            immediate,
        }
    }

    pub(super) fn set_sps(&mut self, sps: Sps) {
        let slot = &mut self.sps[usize::from(sps.id & 15)];
        if slot.as_deref() != Some(&sps) {
            *slot = Some(Rc::new(sps));
        }
    }

    pub(super) fn set_pps(&mut self, pps: Pps) {
        let slot = &mut self.pps[usize::from(pps.id & 63)];
        if slot.as_deref() != Some(&pps) {
            *slot = Some(Rc::new(pps));
        }
    }

    /// Forgets all pictures; decoding goes on at a random access point. The parameter sets stay.
    pub(super) fn reset(&mut self) {
        self.frames.clear();
        self.start = true;
    }

    /// An end of sequence unit: the next picture starts over, what is decoded still gets shown.
    pub(super) fn end_sequence(&mut self) {
        self.start = true;
    }

    /// All pictures that still have to be shown, in order.
    pub(super) fn drain(&mut self) -> Vec<Output> {
        let mut output = Vec::new();
        while let Some(next) = self.bump() {
            output.push(next);
        }
        output
    }

    /// Takes the picture with the lowest order count out for display.
    fn bump(&mut self) -> Option<Output> {
        let frame = self
            .frames
            .iter_mut()
            .filter(|frame| frame.pending.is_some())
            .min_by_key(|frame| frame.poc)?;
        let next = (frame.surface, frame.pending.take()?);
        self.drop_unused();
        Some(next)
    }

    fn drop_unused(&mut self) {
        self.frames
            .retain(|frame| frame.marking != Marking::Unused || frame.pending.is_some());
    }

    /// More pictures wait for display than the stream allows (C.5.2.2, C.5.2.3).
    fn must_output(&self, sps: &Sps) -> bool {
        let (reorder, latency) = if self.immediate {
            (0, None)
        } else {
            (usize::from(sps.max_num_reorder), sps.max_latency)
        };
        let pending = || self.frames.iter().filter(|frame| frame.pending.is_some());
        pending().count() > reorder
            || latency.is_some_and(|max| pending().any(|frame| frame.latency >= max))
    }

    /// Starts the picture whose first slice segment is `nal`. A failure loses only this picture, except in live video,
    /// where a missing reference asks for a new keyframe instead of being made up.
    pub(super) fn begin(&mut self, header: NalHeader, nal: &[u8], pts: i64) -> Result<Step> {
        let pps = slice_pps_id(header, nal)
            .and_then(|id| self.pps.get(usize::from(id))?.clone())
            .ok_or_else(|| Error::failed("HEVC slice without its picture parameter set"))?;
        let sps = self.sps[usize::from(pps.sps_id & 15)]
            .clone()
            .ok_or_else(|| Error::failed("HEVC slice without its sequence parameter set"))?;
        let same_sequence = self.active.as_ref() == Some(&sps);
        let sequence_start = header.is_irap()
            && (header.is_idr() || header.is_bla() || self.start || !same_sequence);
        if !sequence_start {
            if self.start {
                return Err(Error::failed("HEVC decoding must start at a keyframe"));
            }
            if !same_sequence {
                return Err(Error::failed("HEVC sequence changed without a keyframe"));
            }
            if self.skip_leading && header.is_rasl() {
                return Ok(Step::Skip);
            }
        }
        check_supported(&sps)?;
        if !pps.fits(&sps) {
            return Err(Error::failed("HEVC parameter sets do not match"));
        }
        let slice = SliceHeader::parse(header, nal, &sps, &pps)
            .ok_or_else(|| Error::failed("invalid HEVC slice header"))?;
        let used = |list: &[(i32, bool)]| list.iter().filter(|(_, used)| *used).count();
        if used(&slice.short_term.before)
            + used(&slice.short_term.after)
            + slice.long_term.iter().filter(|entry| entry.used).count()
            > MAX_CURRENT_REFERENCES
        {
            return Err(Error::failed("HEVC slice with too many references"));
        }

        // Picture order count, 8.3.1. Damaged streams can count past any limit, so this wraps.
        let max_lsb = 1i32 << sps.log2_max_poc_lsb;
        let lsb = slice.poc_lsb as i32;
        let msb = if sequence_start {
            0
        } else {
            let previous_lsb = self.previous_poc & (max_lsb - 1);
            let previous_msb = self.previous_poc.wrapping_sub(previous_lsb);
            if lsb < previous_lsb && previous_lsb - lsb >= max_lsb / 2 {
                previous_msb.wrapping_add(max_lsb)
            } else if lsb > previous_lsb && lsb - previous_lsb > max_lsb / 2 {
                previous_msb.wrapping_sub(max_lsb)
            } else {
                previous_msb
            }
        };
        let poc = msb.wrapping_add(lsb);
        if header.anchors_order_count() {
            self.previous_poc = poc;
        }
        if header.is_irap() {
            self.skip_leading = sequence_start;
        }
        self.start = false;

        let mut output = Vec::new();
        let size = buffer_size(&sps);
        let (mut current, mut fills) = (CurrentSets::default(), Vec::new());
        if sequence_start {
            output = self.drain();
            self.frames.clear();
            self.active = Some(Rc::clone(&sps));
        } else {
            // Where the content of each picture is, also of those the reference picture set lets go.
            let held: Vec<(i32, usize)> = self
                .frames
                .iter()
                .map(|frame| (frame.poc, frame.surface))
                .collect();
            current = self.apply_reference_sets(&slice, poc, max_lsb);
            self.drop_unused();
            while (self.must_output(&sps) || self.frames.len() >= size)
                && let Some(next) = self.bump()
            {
                output.push(next);
            }
            // A stream that keeps more references than there is room for loses the oldest ones.
            while self.frames.len() > size {
                let oldest = self
                    .frames
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, frame)| frame.poc)
                    .map(|(index, _)| index);
                let Some(oldest) = oldest else { break };
                self.frames.swap_remove(oldest);
            }
            if self.immediate && current.all().any(|(poc, _)| self.reference(poc).is_none()) {
                self.reset();
                return Err(Error::failed("HEVC reference picture lost"));
            }
            fills = self.replace_missing(&current, &held, size);
        }

        let surface = self
            .free_surface(size + 1)
            .ok_or_else(|| Error::failed("no free HEVC surface"))?;
        let mut plan = PicturePlan {
            header,
            surface,
            poc,
            references: Vec::new(),
            before: Vec::new(),
            after: Vec::new(),
            long_term: Vec::new(),
            fills,
            slice,
            pps,
            sps,
        };
        self.list_references(&current, &mut plan);
        self.frames.push(Frame {
            surface,
            poc,
            marking: Marking::ShortTerm,
            pending: plan.slice.output.then_some(pts),
            latency: 0,
        });
        Ok(Step::Decode {
            output,
            new_sequence: sequence_start,
            plan: Box::new(plan),
        })
    }

    /// The current picture could not be decoded and is not shown.
    pub(super) fn abandon(&mut self, plan: &PicturePlan) {
        for frame in &mut self.frames {
            if frame.surface == plan.surface {
                frame.pending = None;
            }
        }
    }

    /// The current picture is decoded: gives what can be shown now ("bumping", C.5.2.3).
    pub(super) fn finish(&mut self, plan: &PicturePlan) -> Vec<Output> {
        if plan.slice.output {
            for frame in &mut self.frames {
                if frame.pending.is_some() && frame.poc > plan.poc {
                    frame.latency += 1;
                }
            }
        }
        let mut output = Vec::new();
        while self.must_output(&plan.sps)
            && let Some(next) = self.bump()
        {
            output.push(next);
        }
        output
    }

    /// Marks the pictures the reference picture sets of `slice` name and lets go of the rest (8.3.2). Gives the order
    /// counts the current picture itself refers to.
    fn apply_reference_sets(&mut self, slice: &SliceHeader, poc: i32, max_lsb: i32) -> CurrentSets {
        let mut current = CurrentSets::default();
        let mut markings = vec![Marking::Unused; self.frames.len()];
        for entry in &slice.long_term {
            let lsb = entry.poc_lsb as i32;
            let full = entry.msb_cycle.map(|cycle| {
                poc.wrapping_sub((cycle as i32).wrapping_mul(max_lsb))
                    .wrapping_sub(poc & (max_lsb - 1))
                    .wrapping_add(lsb)
            });
            let found = self.frames.iter().position(|frame| {
                frame.marking != Marking::Unused
                    && match full {
                        Some(full) => frame.poc == full,
                        None => frame.poc & (max_lsb - 1) == lsb,
                    }
            });
            if let Some(index) = found {
                markings[index] = Marking::LongTerm;
            }
            if entry.used {
                let named = found.map(|index| self.frames[index].poc);
                current.long_term.push(named.or(full).unwrap_or(lsb));
            }
        }
        for (list, used_list) in [
            (&slice.short_term.before, &mut current.before),
            (&slice.short_term.after, &mut current.after),
        ] {
            for &(delta, used) in list {
                let wanted = poc.wrapping_add(delta);
                let found = self
                    .frames
                    .iter()
                    .position(|frame| frame.marking == Marking::ShortTerm && frame.poc == wanted);
                if let Some(index) = found
                    && markings[index] == Marking::Unused
                {
                    markings[index] = Marking::ShortTerm;
                }
                if used {
                    used_list.push(wanted);
                }
            }
        }
        for (frame, marking) in self.frames.iter_mut().zip(markings) {
            frame.marking = marking;
        }
        current
    }

    /// Makes up the references of the current picture that are not there (8.3.3), as copies of the closest picture.
    fn replace_missing(
        &mut self,
        current: &CurrentSets,
        held: &[(i32, usize)],
        size: usize,
    ) -> Vec<(usize, usize)> {
        let mut fills = Vec::new();
        for (poc, marking) in current.all() {
            if self.reference(poc).is_some() {
                continue;
            }
            // One surface has to stay free for the current picture.
            if self.frames.len() >= size {
                break;
            }
            let Some(surface) = self.free_surface(size + 1) else {
                break;
            };
            let closest = held
                .iter()
                .min_by_key(|(other, _)| other.abs_diff(poc))
                .map(|&(_, source)| source);
            if let Some(source) = closest.filter(|source| *source != surface) {
                fills.push((surface, source));
            }
            self.frames.push(Frame {
                surface,
                poc,
                marking,
                pending: None,
                latency: 0,
            });
        }
        fills
    }

    fn reference(&self, poc: i32) -> Option<&Frame> {
        self.frames
            .iter()
            .find(|frame| frame.marking != Marking::Unused && frame.poc == poc)
    }

    fn free_surface(&self, count: usize) -> Option<usize> {
        (0..count).find(|surface| self.frames.iter().all(|frame| frame.surface != *surface))
    }

    /// Fills in the reference lists of `plan`.
    fn list_references(&self, current: &CurrentSets, plan: &mut PicturePlan) {
        let PicturePlan {
            references,
            before,
            after,
            long_term,
            ..
        } = plan;
        let mut index_of = |frame: &Frame| {
            let known = references
                .iter()
                .position(|reference| reference.surface == frame.surface);
            known.unwrap_or_else(|| {
                references.push(Reference {
                    surface: frame.surface,
                    poc: frame.poc,
                    long_term: frame.marking == Marking::LongTerm,
                });
                references.len() - 1
            }) as u8
        };
        for (pocs, list) in [
            (&current.before, before),
            (&current.after, after),
            (&current.long_term, long_term),
        ] {
            list.extend(
                pocs.iter()
                    .filter_map(|poc| self.reference(*poc))
                    .map(&mut index_of),
            );
        }
        for frame in &self.frames {
            if frame.marking != Marking::Unused {
                index_of(frame);
            }
        }
    }
}

/// Order counts of the pictures the current one refers to.
#[derive(Debug, Default)]
struct CurrentSets {
    before: Vec<i32>,
    after: Vec<i32>,
    long_term: Vec<i32>,
}

impl CurrentSets {
    fn all(&self) -> impl Iterator<Item = (i32, Marking)> {
        let short = self.before.iter().chain(&self.after);
        short
            .map(|poc| (*poc, Marking::ShortTerm))
            .chain(self.long_term.iter().map(|poc| (*poc, Marking::LongTerm)))
    }
}

#[cfg(test)]
mod tests {
    use super::super::hevc_syntax::{
        ShortTermSet,
        tests::{Noise, SpsSpec, Writer, pps_nal, write_set},
    };
    use super::*;
    use crate::hevc::{NAL_CRA_NUT, NAL_IDR_W_RADL};

    const TRAIL: u8 = 1;
    const RASL: u8 = 9;
    const RADL: u8 = 7;

    /// One picture of a test stream. Its presentation time is its order count, so output order is easy to read.
    struct Slice {
        kind: u8,
        poc: u32,
        set: ShortTermSet,
        long_term: Vec<(u32, bool)>,
    }

    fn picture(kind: u8, poc: u32, before: &[i32], after: &[i32]) -> Slice {
        let used = |list: &[i32]| list.iter().map(|&delta| (delta, true)).collect();
        Slice {
            kind,
            poc,
            set: ShortTermSet {
                before: used(before),
                after: used(after),
            },
            long_term: Vec::new(),
        }
    }

    impl Slice {
        fn nal(&self, long_term: bool) -> Vec<u8> {
            let mut w = Writer::default();
            w.flag(true);
            if self.kind >= 16 {
                w.flag(false);
            }
            w.ue(0).ue(1);
            if self.kind != NAL_IDR_W_RADL {
                w.bits(self.poc & 255, 8).flag(false);
                write_set(&mut w, &self.set);
                if long_term {
                    w.ue(self.long_term.len() as u32);
                    for &(lsb, used) in &self.long_term {
                        w.bits(lsb, 8).flag(used).flag(false);
                    }
                }
            }
            w.bits(0xffff, 16);
            w.nal(self.kind)
        }
    }

    fn buffer(spec: &SpsSpec, immediate: bool) -> PictureBuffer {
        let mut buffer = PictureBuffer::new(immediate);
        buffer.set_sps(Sps::parse(&spec.nal()).expect("sps"));
        buffer.set_pps(Pps::parse(&pps_nal(None)).expect("pps"));
        buffer
    }

    /// Decodes `slice`: what came out (by presentation time) and the plan, `None` for a skipped picture.
    fn step(
        buffer: &mut PictureBuffer,
        slice: &Slice,
        long_term: bool,
    ) -> (Vec<i64>, Option<Box<PicturePlan>>) {
        let nal = slice.nal(long_term);
        let header = NalHeader::read(&nal).unwrap();
        match buffer.begin(header, &nal, i64::from(slice.poc)).unwrap() {
            Step::Skip => (Vec::new(), None),
            Step::Decode {
                mut output, plan, ..
            } => {
                check_plan(&plan);
                output.extend(buffer.finish(&plan));
                (output.into_iter().map(|(_, pts)| pts).collect(), Some(plan))
            }
        }
    }

    /// What the graphics card relies on.
    fn check_plan(plan: &PicturePlan) {
        let surfaces = surface_count(&plan.sps);
        assert!(plan.surface < surfaces);
        for (index, reference) in plan.references.iter().enumerate() {
            assert!(reference.surface < surfaces && reference.surface != plan.surface);
            assert!(
                plan.references[..index]
                    .iter()
                    .all(|other| other.surface != reference.surface)
            );
        }
        assert!(plan.references.len() <= 15);
        for list in [&plan.before, &plan.after, &plan.long_term] {
            assert!(list.len() <= 8);
            assert!(
                list.iter()
                    .all(|&index| usize::from(index) < plan.references.len())
            );
        }
        for &(target, source) in &plan.fills {
            assert!(target < surfaces && source < surfaces && target != plan.surface);
        }
    }

    fn run(buffer: &mut PictureBuffer, slices: &[Slice]) -> Vec<i64> {
        let mut shown = Vec::new();
        for slice in slices {
            shown.extend(step(buffer, slice, false).0);
        }
        shown.extend(buffer.drain().into_iter().map(|(_, pts)| pts));
        shown
    }

    #[test]
    fn a_pyramid_of_b_pictures_comes_out_in_display_order() {
        let mut buffer = buffer(&SpsSpec::default(), false);
        let slices = [
            picture(NAL_IDR_W_RADL, 0, &[], &[]),
            picture(TRAIL, 4, &[-4], &[]),
            picture(TRAIL, 2, &[-2], &[2]),
            picture(TRAIL, 1, &[-1], &[1, 3]),
            picture(TRAIL, 3, &[-1, -3], &[1]),
            picture(TRAIL, 8, &[-4], &[]),
            picture(TRAIL, 6, &[-2], &[2]),
        ];
        let mut early = Vec::new();
        for slice in &slices[..5] {
            early.extend(step(&mut buffer, slice, false).0);
        }
        // Two pictures may wait, so the first three are out once the fifth is decoded.
        assert_eq!(early, [0, 1, 2]);
        assert_eq!(run(&mut buffer, &slices[5..]), [3, 4, 6, 8]);
    }

    #[test]
    fn references_are_listed_by_set() {
        let mut buffer = buffer(&SpsSpec::default(), false);
        for slice in [
            picture(NAL_IDR_W_RADL, 0, &[], &[]),
            picture(TRAIL, 4, &[-4], &[]),
        ] {
            step(&mut buffer, &slice, false);
        }
        let mut last = picture(TRAIL, 2, &[], &[2]);
        // Kept for later, not used by this picture.
        last.set.before = vec![(-2, false)];
        let plan = step(&mut buffer, &last, false).1.unwrap();
        assert_eq!(plan.poc, 2);
        let pocs: Vec<_> = plan.references.iter().map(|r| r.poc).collect();
        assert_eq!(pocs, [4, 0]);
        assert!(plan.before.is_empty() && plan.long_term.is_empty());
        assert_eq!(plan.after, [0]);
    }

    #[test]
    fn an_open_gop_skips_leading_pictures_only_after_a_seek() {
        let gop = || {
            [
                picture(NAL_CRA_NUT, 8, &[], &[]),
                picture(RASL, 6, &[-2], &[2]),
                picture(TRAIL, 9, &[-1], &[]),
            ]
        };
        let mut buffer = buffer(&SpsSpec::default(), false);
        let mut played = vec![
            picture(NAL_IDR_W_RADL, 0, &[], &[]),
            picture(TRAIL, 4, &[-4], &[]),
        ];
        let mut cra = gop();
        // The open GOP keeps the picture its leading picture needs.
        cra[0].set.before = vec![(-4, false)];
        cra[1].set.before = vec![(-2, true)];
        played.extend(cra);
        assert_eq!(run(&mut buffer, &played), [0, 4, 6, 8, 9]);

        buffer.reset();
        assert_eq!(run(&mut buffer, &gop()), [8, 9]);

        // The same after an end of sequence unit; leading pictures that need nothing from before stay.
        buffer.end_sequence();
        let mut closed = gop();
        closed[1] = picture(RADL, 7, &[], &[1]);
        assert_eq!(run(&mut buffer, &closed), [7, 8, 9]);
    }

    #[test]
    fn decoding_waits_for_a_random_access_picture() {
        let mut buffer = buffer(&SpsSpec::default(), false);
        let slice = picture(TRAIL, 1, &[-1], &[]).nal(false);
        let header = NalHeader::read(&slice).unwrap();
        assert!(buffer.begin(header, &slice, 0).is_err());
        assert_eq!(
            run(&mut buffer, &[picture(NAL_IDR_W_RADL, 0, &[], &[])]),
            [0]
        );
        buffer.reset();
        assert!(buffer.begin(header, &slice, 0).is_err());
    }

    #[test]
    fn order_counts_go_on_past_the_wrap_of_their_low_bits() {
        let mut buffer = buffer(&SpsSpec::default(), false);
        step(&mut buffer, &picture(NAL_IDR_W_RADL, 0, &[], &[]), false);
        for poc in 1..600 {
            let slice = picture(TRAIL, poc, &[-1], &[]);
            let plan = step(&mut buffer, &slice, false).1.unwrap();
            assert_eq!(plan.poc, poc as i32);
            assert_eq!(plan.references[0].poc, poc as i32 - 1);
            assert!(plan.fills.is_empty());
        }
    }

    #[test]
    fn long_term_references_are_found_by_their_low_bits() {
        let spec = SpsSpec {
            long_term: Some(Vec::new()),
            ..SpsSpec::default()
        };
        let mut buffer = buffer(&spec, false);
        step(&mut buffer, &picture(NAL_IDR_W_RADL, 0, &[], &[]), true);
        for poc in 1..5 {
            let mut slice = picture(TRAIL, poc, &[], &[]);
            slice.long_term = vec![(0, true)];
            if poc > 1 {
                slice.set.before = vec![(-1, true)];
            }
            // The syntax writer sends the list count of the SPS only when that list has entries.
            let plan = step(&mut buffer, &slice, true).1.unwrap();
            let long = plan.references[usize::from(plan.long_term[0])];
            assert_eq!((long.poc, long.long_term), (0, true));
            assert_eq!(plan.before.len(), usize::from(poc > 1));
            assert!(plan.fills.is_empty());
        }
    }

    #[test]
    fn a_lost_reference_is_replaced_by_the_closest_picture() {
        let mut buffer = buffer(&SpsSpec::default(), false);
        let first = step(&mut buffer, &picture(NAL_IDR_W_RADL, 0, &[], &[]), false).1;
        let kept = step(&mut buffer, &picture(TRAIL, 1, &[-1], &[]), false).1;
        // Picture 2 got lost.
        let plan = step(&mut buffer, &picture(TRAIL, 3, &[-1, -2], &[]), false)
            .1
            .unwrap();
        let made_up = plan.references[usize::from(plan.before[0])];
        assert_eq!(made_up.poc, 2);
        let source = kept.unwrap().surface;
        assert_eq!(plan.fills, [(made_up.surface, source)]);
        assert_ne!(made_up.surface, first.unwrap().surface.max(plan.surface));
        // It is no picture of the stream and never shows.
        let shown: Vec<_> = buffer.drain().iter().map(|(_, pts)| *pts).collect();
        assert_eq!(shown.last(), Some(&3));
        assert!(!shown.contains(&2));
    }

    #[test]
    fn live_video_shows_every_picture_at_once_and_latency_limits_hold() {
        let mut live = buffer(&SpsSpec::default(), true);
        for poc in 0..4 {
            let slice = if poc == 0 {
                picture(NAL_IDR_W_RADL, 0, &[], &[])
            } else {
                picture(TRAIL, poc, &[-1], &[])
            };
            assert_eq!(step(&mut live, &slice, false).0, [i64::from(poc)]);
        }

        // A lost picture is not papered over: the stream has to send a keyframe.
        let mut next = |slice: Slice| {
            let nal = slice.nal(false);
            live.begin(NalHeader::read(&nal).unwrap(), &nal, 0).is_ok()
        };
        assert!(!next(picture(TRAIL, 6, &[-1], &[])));
        assert!(!next(picture(TRAIL, 7, &[-1], &[])));
        assert!(next(picture(NAL_IDR_W_RADL, 0, &[], &[])));

        // Four pictures may wait, and picture 8 for no more than four that are shown before it.
        let spec = SpsSpec {
            reorder: 4,
            latency_plus1: 1,
            ..SpsSpec::default()
        };
        let sps = Sps::parse(&spec.nal()).unwrap();
        assert_eq!(sps.max_latency, Some(4));
        let mut limited = buffer(&spec, false);
        let slices = [
            picture(NAL_IDR_W_RADL, 0, &[], &[]),
            picture(TRAIL, 8, &[-8], &[]),
            picture(TRAIL, 1, &[-1], &[7]),
            picture(TRAIL, 2, &[-2], &[6]),
            picture(TRAIL, 3, &[-3], &[5]),
        ];
        let shown: Vec<_> = slices
            .iter()
            .flat_map(|slice| step(&mut limited, slice, false).0)
            .collect();
        assert_eq!(shown, [0]);
        let last = picture(TRAIL, 4, &[-4], &[4]);
        assert_eq!(step(&mut limited, &last, false).0, [1, 2, 3, 4, 8]);
    }

    #[test]
    fn a_new_size_starts_a_new_sequence() {
        let mut buffer = buffer(&SpsSpec::default(), false);
        step(&mut buffer, &picture(NAL_IDR_W_RADL, 0, &[], &[]), false);
        step(&mut buffer, &picture(TRAIL, 1, &[-1], &[]), false);
        let other = SpsSpec {
            width: 1280,
            height: 720,
            ..SpsSpec::default()
        };
        buffer.set_sps(Sps::parse(&other.nal()).unwrap());
        // Pictures of the old sequence cannot go on with the new parameters.
        let nal = picture(TRAIL, 2, &[-1], &[]).nal(false);
        assert!(
            buffer
                .begin(NalHeader::read(&nal).unwrap(), &nal, 2)
                .is_err()
        );
        let nal = picture(NAL_CRA_NUT, 3, &[], &[]).nal(false);
        let Step::Decode {
            output,
            new_sequence,
            plan,
        } = buffer
            .begin(NalHeader::read(&nal).unwrap(), &nal, 3)
            .unwrap()
        else {
            panic!("skipped a keyframe");
        };
        assert!(new_sequence && plan.references.is_empty());
        assert_eq!(output.iter().map(|o| o.1).collect::<Vec<_>>(), [0, 1]);
    }

    #[test]
    fn profiles_and_sizes_the_card_cannot_take_are_refused() {
        let check = |spec: SpsSpec| check_supported(&Sps::parse(&spec.nal()).unwrap());
        assert!(check(SpsSpec::default()).is_ok());
        let ten_bit = SpsSpec {
            profile: 2,
            depth: 10,
            ..SpsSpec::default()
        };
        assert!(check(ten_bit.clone()).is_ok());
        assert!(
            check(SpsSpec {
                depth: 12,
                ..ten_bit.clone()
            })
            .is_err()
        );
        assert!(
            check(SpsSpec {
                profile: 4,
                ..ten_bit
            })
            .is_err()
        );
        assert!(
            check(SpsSpec {
                width: 16_384,
                height: 8192,
                ..SpsSpec::default()
            })
            .is_err()
        );
    }

    #[test]
    fn damaged_streams_stay_inside_the_buffer() {
        let mut noise = Noise(0x1234_5678_9abc_def1);
        for round in 0..400 {
            let spec = SpsSpec {
                buffering: 1 + (noise.next() % 6) as u32,
                reorder: (noise.next() % 8) as u32,
                latency_plus1: (noise.next() % 4) as u32,
                long_term: (round % 2 == 0).then(Vec::new),
                ..SpsSpec::default()
            };
            let mut buffer = buffer(&spec, round % 5 == 0);
            for number in 0..120 {
                let kinds = [TRAIL, TRAIL, TRAIL, 0, RASL, RADL, NAL_CRA_NUT];
                let kind = match number {
                    0 => NAL_IDR_W_RADL,
                    _ => kinds[noise.next() % kinds.len()],
                };
                let mut deltas = |sign: i32| -> Vec<(i32, bool)> {
                    let mut delta = 0;
                    (0..noise.next() % 5)
                        .map(|_| {
                            delta += sign * (1 + (noise.next() % 6) as i32);
                            (delta, !noise.next().is_multiple_of(3))
                        })
                        .collect()
                };
                let set = ShortTermSet {
                    before: deltas(-1),
                    after: deltas(1),
                };
                let mut slice = picture(kind, (noise.next() % 256) as u32, &[], &[]);
                slice.set = set;
                slice.long_term = (0..noise.next() % 3)
                    .map(|_| ((noise.next() % 256) as u32, true))
                    .collect();
                let mut nal = slice.nal(round % 2 == 0);
                if noise.next().is_multiple_of(4) {
                    let at = 2 + noise.next() % (nal.len() - 2);
                    nal[at] = noise.next() as u8;
                }
                let header = NalHeader::read(&nal).unwrap();
                if let Ok(Step::Decode { output, plan, .. }) = buffer.begin(header, &nal, 0) {
                    check_plan(&plan);
                    let surfaces = surface_count(&plan.sps);
                    assert!(output.iter().all(|(surface, _)| *surface < surfaces));
                    buffer.finish(&plan);
                    assert!(buffer.frames.len() <= surfaces);
                }
            }
        }
    }
}
