//! A small TensorFlow Lite runner for the person-segmentation model the official engine ships
//! (`selfie_segmentation.tflite` and `selfie_segmentation_landscape.tflite` next to `discord_voice.node`, MediaPipe
//! Selfie Segmentation, Apache-2.0).
//!
//! It reads the flatbuffer itself and runs exactly the operators those two graphs hold, in float32 on the CPU:
//! DEQUANTIZE (float16 weights, folded at load), CONV_2D, DEPTHWISE_CONV_2D, ADD, MUL, RELU, HARD_SWISH, LOGISTIC,
//! MEAN, AVERAGE_POOL_2D, RESIZE_BILINEAR and MediaPipe's custom `Convolution2DTransposeBias`. Any other operator,
//! a quantised tensor or a malformed file is refused at load, so a model that loads runs. The operator semantics are
//! TensorFlow Lite's reference kernels (NHWC, OHWI filters, SAME padding split low-first).

use crate::lanes::{self, Lanes, Work};
use std::fmt;

/// Why a model file was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelError(pub String);

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ModelError {}

type Result<T> = std::result::Result<T, ModelError>;

fn bad(message: impl Into<String>) -> ModelError {
    ModelError(message.into())
}

// ---- flatbuffer reading ----

#[derive(Clone, Copy)]
struct Fb<'a>(&'a [u8]);

impl<'a> Fb<'a> {
    fn bytes(self, at: usize, len: usize) -> Result<&'a [u8]> {
        at.checked_add(len)
            .and_then(|end| self.0.get(at..end))
            .ok_or_else(|| bad("model file is truncated"))
    }

    fn u16(self, at: usize) -> Result<u16> {
        let b = self.bytes(at, 2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(self, at: usize) -> Result<u32> {
        let b = self.bytes(at, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i32(self, at: usize) -> Result<i32> {
        Ok(self.u32(at)? as i32)
    }

    /// The position an unsigned offset stored at `at` points to.
    fn follow(self, at: usize) -> Result<usize> {
        at.checked_add(self.u32(at)? as usize)
            .filter(|&target| target < self.0.len())
            .ok_or_else(|| bad("model file has an offset out of range"))
    }

    fn table(self, at: usize) -> Result<Table<'a>> {
        let vtable = (at as i64 - i64::from(self.i32(at)?)) as usize;
        let vtable_len = self.u16(vtable)? as usize;
        Ok(Table {
            fb: self,
            at,
            vtable,
            vtable_len,
        })
    }
}

#[derive(Clone, Copy)]
struct Table<'a> {
    fb: Fb<'a>,
    at: usize,
    vtable: usize,
    vtable_len: usize,
}

impl<'a> Table<'a> {
    fn field(&self, index: usize) -> Result<Option<usize>> {
        let slot = 4 + 2 * index;
        if slot + 2 > self.vtable_len {
            return Ok(None);
        }
        let offset = self.fb.u16(self.vtable + slot)? as usize;
        Ok((offset != 0).then_some(self.at + offset))
    }

    fn u8_or(&self, index: usize, default: u8) -> Result<u8> {
        match self.field(index)? {
            Some(at) => Ok(self.fb.bytes(at, 1)?[0]),
            None => Ok(default),
        }
    }

    fn i32_or(&self, index: usize, default: i32) -> Result<i32> {
        match self.field(index)? {
            Some(at) => self.fb.i32(at),
            None => Ok(default),
        }
    }

    fn u32_or(&self, index: usize, default: u32) -> Result<u32> {
        match self.field(index)? {
            Some(at) => self.fb.u32(at),
            None => Ok(default),
        }
    }

    fn table(&self, index: usize) -> Result<Option<Table<'a>>> {
        match self.field(index)? {
            Some(at) => Ok(Some(self.fb.table(self.fb.follow(at)?)?)),
            None => Ok(None),
        }
    }

    /// A vector's first element position and length.
    fn vector(&self, index: usize) -> Result<Option<(usize, usize)>> {
        match self.field(index)? {
            Some(at) => {
                let start = self.fb.follow(at)?;
                let len = self.fb.u32(start)? as usize;
                Ok(Some((start + 4, len)))
            }
            None => Ok(None),
        }
    }

    fn bytes(&self, index: usize) -> Result<&'a [u8]> {
        match self.vector(index)? {
            Some((start, len)) => self.fb.bytes(start, len),
            None => Ok(&[]),
        }
    }

    fn ints(&self, index: usize) -> Result<Vec<i32>> {
        match self.vector(index)? {
            Some((start, len)) => (0..len).map(|k| self.fb.i32(start + 4 * k)).collect(),
            None => Ok(Vec::new()),
        }
    }

    fn tables(&self, index: usize) -> Result<Vec<Table<'a>>> {
        match self.vector(index)? {
            Some((start, len)) => (0..len)
                .map(|k| {
                    let slot = start + 4 * k;
                    self.fb.table(self.fb.follow(slot)?)
                })
                .collect(),
            None => Ok(Vec::new()),
        }
    }

    fn string(&self, index: usize) -> Result<Option<String>> {
        match self.vector(index)? {
            Some((start, len)) => Ok(Some(
                String::from_utf8_lossy(self.fb.bytes(start, len)?).into_owned(),
            )),
            None => Ok(None),
        }
    }
}

// ---- the graph ----

/// TensorFlow Lite builtin operator codes (schema.fbs `BuiltinOperator`).
mod code {
    pub const ADD: i32 = 0;
    pub const AVERAGE_POOL_2D: i32 = 1;
    pub const CONV_2D: i32 = 3;
    pub const DEPTHWISE_CONV_2D: i32 = 4;
    pub const DEQUANTIZE: i32 = 6;
    pub const LOGISTIC: i32 = 14;
    pub const MUL: i32 = 18;
    pub const RELU: i32 = 19;
    pub const RESIZE_BILINEAR: i32 = 23;
    pub const CUSTOM: i32 = 32;
    pub const MEAN: i32 = 40;
    pub const HARD_SWISH: i32 = 117;
}

/// TensorFlow Lite tensor types (schema.fbs `TensorType`).
/// More values than any tensor of a selfie segmentation model holds, by a wide margin.
const MAX_TENSOR_VALUES: usize = 1 << 24;
const FLOAT32: u8 = 0;
const FLOAT16: u8 = 1;
const INT32: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Activation {
    None,
    Relu,
    Relu6,
}

impl Activation {
    fn from_code(code: u8) -> Result<Self> {
        match code {
            0 => Ok(Self::None),
            1 => Ok(Self::Relu),
            3 => Ok(Self::Relu6),
            other => Err(bad(format!("unsupported fused activation {other}"))),
        }
    }

    fn apply(self, value: f32) -> f32 {
        match self {
            Self::None => value,
            Self::Relu => value.max(0.0),
            Self::Relu6 => value.clamp(0.0, 6.0),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Window {
    stride_h: usize,
    stride_w: usize,
    same: bool,
}

#[derive(Clone, Debug)]
enum Kind {
    Conv(Window, Activation),
    Depthwise(Window, Activation),
    Add(Activation),
    Mul(Activation),
    Relu,
    HardSwish,
    Logistic,
    /// Mean over height and width (the only reduction these graphs hold).
    MeanHw,
    AveragePool(Window, usize, usize, Activation),
    ResizeBilinear {
        align_corners: bool,
        half_pixel: bool,
    },
    TransposeBias(Window),
}

#[derive(Clone, Debug)]
struct Op {
    kind: Kind,
    inputs: Vec<usize>,
    output: usize,
    /// The filter of a convolution, laid out [`by_eights`].
    filter: Vec<f32>,
}

/// A loaded model: shapes, folded constants and the operators in order.
pub struct Model {
    shapes: Vec<Vec<usize>>,
    constants: Vec<Option<Vec<f32>>>,
    integers: Vec<Option<Vec<i32>>>,
    ops: Vec<Op>,
    input: usize,
    output: usize,
}

impl fmt::Debug for Model {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Model")
            .field("input", &self.input_shape())
            .field("output", &self.shapes[self.output])
            .field("ops", &self.ops.len())
            .finish()
    }
}

fn half_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits >> 15) << 31;
    let exponent = u32::from((bits >> 10) & 0x1f);
    let mantissa = u32::from(bits & 0x3ff);
    let value = match (exponent, mantissa) {
        (0, 0) => sign,
        (0, _) => {
            // Subnormal: normalise.
            let mut e = 127 - 15 + 1;
            let mut m = mantissa;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | (e << 23) | ((m & 0x3ff) << 13)
        }
        (0x1f, 0) => sign | 0x7f80_0000,
        (0x1f, _) => sign | 0x7fc0_0000,
        _ => sign | ((exponent + 127 - 15) << 23) | (mantissa << 13),
    };
    f32::from_bits(value)
}

fn window(
    table: Option<Table<'_>>,
    padding: usize,
    stride_w: usize,
    stride_h: usize,
) -> Result<Window> {
    let (same, sw, sh) = match table {
        Some(t) => (
            t.u8_or(padding, 0)? == 0,
            t.i32_or(stride_w, 1)?,
            t.i32_or(stride_h, 1)?,
        ),
        None => (true, 1, 1),
    };
    if sw < 1 || sh < 1 {
        return Err(bad("stride must be positive"));
    }
    Ok(Window {
        stride_h: sh as usize,
        stride_w: sw as usize,
        same,
    })
}

impl Model {
    /// Parses a `.tflite` file. Only the operators listed in the module docs are accepted.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 8 || &bytes[4..8] != b"TFL3" {
            return Err(bad("not a TensorFlow Lite model (no TFL3 identifier)"));
        }
        let fb = Fb(bytes);
        let root = fb.table(fb.follow(0)?)?;
        let codes: Vec<(i32, Option<String>)> = root
            .tables(1)?
            .iter()
            .map(|t| {
                let deprecated = i32::from(t.u8_or(0, 0)? as i8);
                let builtin = t.i32_or(3, 0)?;
                Ok((deprecated.max(builtin), t.string(1)?))
            })
            .collect::<Result<_>>()?;
        let buffers: Vec<&[u8]> = root
            .tables(4)?
            .iter()
            .map(|t| t.bytes(0))
            .collect::<Result<_>>()?;
        let subgraphs = root.tables(2)?;
        let graph = subgraphs.first().ok_or_else(|| bad("model has no graph"))?;
        let tensor_tables = graph.tables(0)?;
        let mut shapes = Vec::with_capacity(tensor_tables.len());
        let mut kinds = Vec::with_capacity(tensor_tables.len());
        let mut constants: Vec<Option<Vec<f32>>> = Vec::with_capacity(tensor_tables.len());
        let mut integers: Vec<Option<Vec<i32>>> = Vec::with_capacity(tensor_tables.len());
        for t in &tensor_tables {
            let shape: Vec<usize> = t
                .ints(0)?
                .into_iter()
                .map(|d| usize::try_from(d).map_err(|_| bad("negative tensor dimension")))
                .collect::<Result<_>>()?;
            let kind = t.u8_or(1, FLOAT32)?;
            let buffer = t.u32_or(2, 0)? as usize;
            if t.table(4)?
                .is_some_and(|q| q.vector(1).ok().flatten().is_some_and(|(_, n)| n > 0))
            {
                return Err(bad("quantised tensors are not supported"));
            }
            let data = buffers.get(buffer).copied().unwrap_or(&[]);
            // The largest tensor of the real models has under two million values; a file that declares far more is
            // refused before anything is allocated for it.
            let count = shape
                .iter()
                .try_fold(1usize, |all, side| all.checked_mul(*side))
                .filter(|count| *count <= MAX_TENSOR_VALUES)
                .ok_or_else(|| bad("tensor is too large"))?;
            let (constant, integer) = match (kind, data.is_empty()) {
                (_, true) => (None, None),
                (FLOAT32, false) if data.len() == count * 4 => (
                    Some(
                        data.chunks_exact(4)
                            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                            .collect(),
                    ),
                    None,
                ),
                (FLOAT16, false) if data.len() == count * 2 => (
                    Some(
                        data.chunks_exact(2)
                            .map(|b| half_to_f32(u16::from_le_bytes([b[0], b[1]])))
                            .collect(),
                    ),
                    None,
                ),
                (INT32, false) if data.len() == count * 4 => (
                    None,
                    Some(
                        data.chunks_exact(4)
                            .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                            .collect(),
                    ),
                ),
                _ => return Err(bad("constant tensor has an unsupported type or size")),
            };
            shapes.push(shape);
            kinds.push(kind);
            constants.push(constant);
            integers.push(integer);
        }
        let index = |raw: i32| -> Result<usize> {
            usize::try_from(raw)
                .ok()
                .filter(|&i| i < shapes.len())
                .ok_or_else(|| bad("operator names a tensor that does not exist"))
        };
        let inputs = graph.ints(1)?;
        let outputs = graph.ints(2)?;
        let (&[input], &[output]) = (inputs.as_slice(), outputs.as_slice()) else {
            return Err(bad("model must have one input and one output"));
        };
        let (input, output) = (index(input)?, index(output)?);
        let mut ops = Vec::new();
        for t in graph.tables(3)? {
            let opcode = t.u32_or(0, 0)? as usize;
            let (builtin, custom) = codes
                .get(opcode)
                .ok_or_else(|| bad("operator code out of range"))?;
            let op_inputs: Vec<usize> = t.ints(1)?.into_iter().map(index).collect::<Result<_>>()?;
            let op_outputs = t.ints(2)?;
            let &[out] = op_outputs.as_slice() else {
                return Err(bad("operator must have one output"));
            };
            let out = index(out)?;
            let options = t.table(4)?;
            let act = |field: usize| -> Result<Activation> {
                Activation::from_code(match options {
                    Some(o) => o.u8_or(field, 0)?,
                    None => 0,
                })
            };
            let kind = match *builtin {
                code::DEQUANTIZE => {
                    // Folded: the float16 constant was already widened at load.
                    let source = *op_inputs
                        .first()
                        .ok_or_else(|| bad("DEQUANTIZE without input"))?;
                    let value = constants[source]
                        .clone()
                        .ok_or_else(|| bad("DEQUANTIZE of a non-constant tensor"))?;
                    constants[out] = Some(value);
                    continue;
                }
                code::CONV_2D => Kind::Conv(window(options, 0, 1, 2)?, act(3)?),
                code::DEPTHWISE_CONV_2D => {
                    let multiplier = match options {
                        Some(o) => o.i32_or(3, 1)?,
                        None => 1,
                    };
                    if multiplier != 1 {
                        return Err(bad("depth multiplier other than 1 is not supported"));
                    }
                    Kind::Depthwise(window(options, 0, 1, 2)?, act(4)?)
                }
                code::ADD => Kind::Add(act(0)?),
                code::MUL => Kind::Mul(act(0)?),
                code::RELU => Kind::Relu,
                code::HARD_SWISH => Kind::HardSwish,
                code::LOGISTIC => Kind::Logistic,
                code::MEAN => {
                    let axes = op_inputs
                        .get(1)
                        .and_then(|&a| integers[a].clone())
                        .ok_or_else(|| bad("MEAN without constant axes"))?;
                    let mut sorted = axes;
                    sorted.sort_unstable();
                    if sorted != [1, 2] {
                        return Err(bad("MEAN over axes other than height and width"));
                    }
                    Kind::MeanHw
                }
                code::AVERAGE_POOL_2D => {
                    let o = options.ok_or_else(|| bad("AVERAGE_POOL_2D without options"))?;
                    let fw = o.i32_or(3, 1)?;
                    let fh = o.i32_or(4, 1)?;
                    if fw < 1 || fh < 1 {
                        return Err(bad("pool size must be positive"));
                    }
                    Kind::AveragePool(window(options, 0, 1, 2)?, fh as usize, fw as usize, act(5)?)
                }
                code::RESIZE_BILINEAR => {
                    let (align_corners, half_pixel) = match options {
                        Some(o) => (o.u8_or(2, 0)? != 0, o.u8_or(3, 0)? != 0),
                        None => (false, false),
                    };
                    Kind::ResizeBilinear {
                        align_corners,
                        half_pixel,
                    }
                }
                code::CUSTOM if custom.as_deref() == Some("Convolution2DTransposeBias") => {
                    // MediaPipe's `TfLiteTransposeConvParams`: padding (TfLitePadding: 1 same, 2 valid),
                    // stride_width, stride_height, as three little-endian int32.
                    let raw = t.bytes(5)?;
                    if raw.len() < 12 {
                        return Err(bad("Convolution2DTransposeBias options are too short"));
                    }
                    let read =
                        |k: usize| i32::from_le_bytes([raw[k], raw[k + 1], raw[k + 2], raw[k + 3]]);
                    let (padding, sw, sh) = (read(0), read(4), read(8));
                    if sw < 1 || sh < 1 || !(1..=2).contains(&padding) {
                        return Err(bad("Convolution2DTransposeBias options are invalid"));
                    }
                    Kind::TransposeBias(Window {
                        stride_h: sh as usize,
                        stride_w: sw as usize,
                        same: padding == 1,
                    })
                }
                other => {
                    let name = custom.clone().unwrap_or_else(|| other.to_string());
                    return Err(bad(format!("unsupported operator {name}")));
                }
            };
            ops.push(Op {
                kind,
                inputs: op_inputs,
                output: out,
                filter: Vec::new(),
            });
        }
        let mut model = Self {
            shapes,
            constants,
            integers,
            ops,
            input,
            output,
        };
        model.check(&kinds)?;
        model.lay_out_filters()?;
        Ok(model)
    }

    /// Lays the filters out for [`Interpreter::run`] and lets go of every constant that it does not read.
    fn lay_out_filters(&mut self) -> Result<()> {
        let mut read = vec![false; self.constants.len()];
        for op in &mut self.ops {
            let shape = |t: usize| four_any(&self.shapes[t]);
            let shape = match op.kind {
                Kind::Conv(..) => Some(shape(op.inputs[1])?),
                Kind::TransposeBias(_) => {
                    // Every place of the kernel is an output of its own.
                    let [outputs, height, width, inputs] = shape(op.inputs[1])?;
                    Some([outputs * height * width, 1, 1, inputs])
                }
                _ => None,
            };
            if let Some(shape) = shape
                && let Some(filter) = self.constants[op.inputs[1]].as_deref()
            {
                op.filter = by_eights(filter, shape);
            }
            for (at, input) in op.inputs.iter().enumerate() {
                read[*input] |= at != 1 || shape.is_none();
            }
        }
        for (constant, read) in self.constants.iter_mut().zip(read) {
            if !read && constant.is_some() {
                *constant = Some(Vec::new());
            }
        }
        Ok(())
    }

    /// Shape checks so that [`Interpreter::run`] cannot index out of range.
    fn check(&self, kinds: &[u8]) -> Result<()> {
        let four = |t: usize| -> Result<[usize; 4]> {
            match self.shapes[t].as_slice() {
                &[n, h, w, c] if n == 1 => Ok([n, h, w, c]),
                _ => Err(bad("expected a 1xHxWxC tensor")),
            }
        };
        let input = four(self.input)?;
        if input[3] != 3 || kinds[self.input] != FLOAT32 {
            return Err(bad("model input must be a float RGB picture"));
        }
        if four(self.output)?[3] != 1 {
            return Err(bad("model output must be a one-channel mask"));
        }
        for op in &self.ops {
            // An operator writes into a tensor the interpreter allocates; one that holds file data has no room.
            if self.constants.get(op.output).is_none_or(Option::is_some) {
                return Err(bad("operator output is not a variable tensor"));
            }
            let out = four(op.output)?;
            let first = *op
                .inputs
                .first()
                .ok_or_else(|| bad("operator without input"))?;
            let a = four(first)?;
            let constant = |k: usize| -> Result<&Vec<f32>> {
                op.inputs
                    .get(k)
                    .and_then(|&t| self.constants[t].as_ref())
                    .ok_or_else(|| bad("operator weight is not constant"))
            };
            match &op.kind {
                Kind::Conv(w, _) | Kind::TransposeBias(w) => {
                    let filter = op.inputs.get(1).ok_or_else(|| bad("missing filter"))?;
                    let f = four_any(&self.shapes[*filter])?;
                    if f[3] != a[3] || constant(1)?.len() != f.iter().product::<usize>() {
                        return Err(bad("filter does not match the input channels"));
                    }
                    if out[3] != f[0] || constant(2)?.len() != f[0] {
                        return Err(bad("bias does not match the output channels"));
                    }
                    let expected = match op.kind {
                        Kind::Conv(..) => conv_out(a[1], f[1], w.stride_h, w.same)
                            .zip(conv_out(a[2], f[2], w.stride_w, w.same)),
                        _ => transpose_out(a[1], f[1], w.stride_h, w.same)
                            .zip(transpose_out(a[2], f[2], w.stride_w, w.same)),
                    };
                    if expected != Some((out[1], out[2])) {
                        return Err(bad("convolution output size does not match"));
                    }
                }
                Kind::Depthwise(w, _) => {
                    let filter = *op
                        .inputs
                        .get(1)
                        .ok_or_else(|| bad("depthwise convolution without a filter"))?;
                    let f = four_any(
                        self.shapes
                            .get(filter)
                            .ok_or_else(|| bad("depthwise filter out of range"))?,
                    )?;
                    if f[3] != a[3]
                        || out[3] != a[3]
                        || constant(1)?.len() != f.iter().product::<usize>()
                        || constant(2)?.len() != a[3]
                    {
                        return Err(bad("depthwise filter does not match"));
                    }
                    if conv_out(a[1], f[1], w.stride_h, w.same)
                        .zip(conv_out(a[2], f[2], w.stride_w, w.same))
                        != Some((out[1], out[2]))
                    {
                        return Err(bad("depthwise output size does not match"));
                    }
                }
                Kind::Add(_) | Kind::Mul(_) => {
                    let second = *op
                        .inputs
                        .get(1)
                        .ok_or_else(|| bad("binary operator needs two inputs"))?;
                    let b = four(second)?;
                    let broadcast =
                        |x: [usize; 4]| x == out || (x[1] == 1 && x[2] == 1 && x[3] == out[3]);
                    if !broadcast(a) || !broadcast(b) {
                        return Err(bad("unsupported broadcast"));
                    }
                }
                Kind::Relu | Kind::HardSwish | Kind::Logistic => {
                    if a != out {
                        return Err(bad("element-wise operator changes shape"));
                    }
                }
                Kind::MeanHw => {
                    if out != [1, 1, 1, a[3]] {
                        return Err(bad("MEAN must keep dimensions"));
                    }
                }
                Kind::AveragePool(w, fh, fw, _) => {
                    if out[3] != a[3]
                        || conv_out(a[1], *fh, w.stride_h, w.same)
                            .zip(conv_out(a[2], *fw, w.stride_w, w.same))
                            != Some((out[1], out[2]))
                    {
                        return Err(bad("pool output size does not match"));
                    }
                }
                Kind::ResizeBilinear { .. } => {
                    if out[3] != a[3] {
                        return Err(bad("resize changes channels"));
                    }
                    if let Some(size) = op.inputs.get(1).and_then(|&t| self.integers[t].as_ref())
                        && size.as_slice() != [out[1] as i32, out[2] as i32]
                    {
                        return Err(bad("resize size does not match its output"));
                    }
                }
            }
        }
        Ok(())
    }

    /// `[height, width]` of the picture the model takes.
    pub fn input_size(&self) -> (usize, usize) {
        let shape = self.input_shape();
        (shape[1], shape[2])
    }

    /// `[height, width]` of the mask it gives.
    pub fn output_size(&self) -> (usize, usize) {
        let shape = &self.shapes[self.output];
        (shape[1], shape[2])
    }

    fn input_shape(&self) -> &[usize] {
        &self.shapes[self.input]
    }
}

fn four_any(shape: &[usize]) -> Result<[usize; 4]> {
    match *shape {
        [a, b, c, d] => Ok([a, b, c, d]),
        _ => Err(bad("expected a four-dimensional filter")),
    }
}

fn conv_out(size: usize, kernel: usize, stride: usize, same: bool) -> Option<usize> {
    if same {
        Some(size.div_ceil(stride))
    } else {
        size.checked_sub(kernel).map(|rest| rest / stride + 1)
    }
}

fn transpose_out(size: usize, kernel: usize, stride: usize, same: bool) -> Option<usize> {
    if same {
        Some(size * stride)
    } else {
        Some((size - 1) * stride + kernel)
    }
}

/// Leading padding of a SAME window (TensorFlow Lite puts the odd pixel at the end).
fn same_pad(size: usize, kernel: usize, stride: usize, out: usize) -> usize {
    (((out - 1) * stride + kernel).saturating_sub(size)) / 2
}

/// The model with its activation buffers, reused from run to run.
pub struct Interpreter {
    model: std::sync::Arc<Model>,
    values: Vec<Vec<f32>>,
}

impl Interpreter {
    pub fn new(model: std::sync::Arc<Model>) -> Self {
        let values = model
            .shapes
            .iter()
            .enumerate()
            .map(|(t, shape)| match &model.constants[t] {
                Some(_) => Vec::new(),
                None => vec![0.0; shape.iter().product()],
            })
            .collect();
        Self { model, values }
    }

    pub fn model(&self) -> &Model {
        &self.model
    }

    /// Runs the graph on an RGB picture of the model's input size, values 0 to 1, row after row. Returns the mask.
    pub fn run(&mut self, rgb: &[f32]) -> &[f32] {
        let input = self.model.input;
        let slot = &mut self.values[input];
        let n = slot.len().min(rgb.len());
        slot[..n].copy_from_slice(&rgb[..n]);
        for index in 0..self.model.ops.len() {
            let op = &self.model.ops[index];
            let mut out = std::mem::take(&mut self.values[op.output]);
            let value = |t: usize| -> &[f32] {
                match &self.model.constants[t] {
                    Some(c) => c,
                    None => &self.values[t],
                }
            };
            let shape = |t: usize| -> [usize; 4] {
                let s = &self.model.shapes[t];
                [s[0], s[1], s[2], s[3]]
            };
            let tensor = |t: usize| Tensor {
                data: value(t),
                shape: shape(t),
            };
            let a = op.inputs[0];
            let out_shape = shape(op.output);
            // The filter of a convolution as it is laid out for these loops.
            let filter = || Tensor {
                data: &op.filter,
                shape: shape(op.inputs[1]),
            };
            let binary = |times: bool, act: Activation, out: &mut [f32]| {
                lanes::run(Binary {
                    a: value(a),
                    b: value(op.inputs[1]),
                    out,
                    channels: out_shape[3],
                    times,
                    act,
                });
            };
            match &op.kind {
                Kind::Conv(window, act) => lanes::run(Conv {
                    input: tensor(a),
                    filter: filter(),
                    bias: value(op.inputs[2]),
                    window: *window,
                    act: *act,
                    out: &mut out,
                    shape: out_shape,
                }),
                Kind::Depthwise(window, act) => lanes::run(Depthwise {
                    input: tensor(a),
                    filter: tensor(op.inputs[1]),
                    bias: value(op.inputs[2]),
                    window: *window,
                    act: *act,
                    out: &mut out,
                    shape: out_shape,
                }),
                Kind::Add(act) => binary(false, *act, &mut out),
                Kind::Mul(act) => binary(true, *act, &mut out),
                Kind::Relu => unary(value(a), &mut out, |x| x.max(0.0)),
                Kind::HardSwish => lanes::run(HardSwish {
                    input: value(a),
                    out: &mut out,
                }),
                Kind::Logistic => unary(value(a), &mut out, sigmoid),
                Kind::MeanHw => lanes::run(MeanHw {
                    input: value(a),
                    shape: shape(a),
                    out: &mut out,
                }),
                Kind::AveragePool(w, fh, fw, act) => {
                    average_pool(tensor(a), *w, *fh, *fw, *act, &mut out, out_shape)
                }
                Kind::ResizeBilinear {
                    align_corners,
                    half_pixel,
                } => lanes::run(ResizeBilinear {
                    input: value(a),
                    shape: shape(a),
                    align_corners: *align_corners,
                    half_pixel: *half_pixel,
                    out: &mut out,
                    to: out_shape,
                }),
                Kind::TransposeBias(window) => lanes::run(TransposeBias {
                    input: tensor(a),
                    filter: filter(),
                    bias: value(op.inputs[2]),
                    window: *window,
                    out: &mut out,
                    shape: out_shape,
                }),
            }
            self.values[op.output] = out;
        }
        &self.values[self.model.output]
    }
}

/// A tensor's values with its NHWC (or OHWI) shape.
#[derive(Clone, Copy)]
struct Tensor<'a> {
    data: &'a [f32],
    shape: [usize; 4],
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

fn unary(a: &[f32], out: &mut [f32], f: impl Fn(f32) -> f32) {
    for (o, &x) in out.iter_mut().zip(a) {
        *o = f(x);
    }
}

impl Activation {
    #[inline(always)]
    fn apply_eight<L: Lanes>(self, lanes: L, value: L::Eight) -> L::Eight {
        match self {
            Self::None => value,
            Self::Relu => lanes.max(value, lanes.set(0.)),
            Self::Relu6 => lanes.min(lanes.max(value, lanes.set(0.)), lanes.set(6.)),
        }
    }
}

/// `x * (x + 3).clamp(0, 6) / 6`
struct HardSwish<'a> {
    input: &'a [f32],
    out: &'a mut [f32],
}

impl Work for HardSwish<'_> {
    #[inline(always)]
    fn work<L: Lanes>(self, lanes: L) {
        let (three, six) = (lanes.set(3.), lanes.set(6.));
        for at in (0..self.out.len()).step_by(8) {
            let x = lanes.load_at(self.input, at);
            let gate = lanes.min(six, lanes.max(lanes.set(0.), lanes.add(x, three)));
            lanes.store_at(lanes.div(lanes.mul(x, gate), six), self.out, at);
        }
    }
}

/// A sum or a product of two tensors of the same shape, or of one and a value per channel (`[1,1,1,C]`) on either side.
struct Binary<'a> {
    a: &'a [f32],
    b: &'a [f32],
    out: &'a mut [f32],
    channels: usize,
    times: bool,
    act: Activation,
}

impl Work for Binary<'_> {
    #[inline(always)]
    fn work<L: Lanes>(self, lanes: L) {
        let len = self.out.len();
        for (pixel, out) in self.out.chunks_exact_mut(self.channels).enumerate() {
            let place = |values: &[f32]| if values.len() == len { pixel * self.channels } else { 0 };
            let (a, b) = (&self.a[place(self.a)..][..self.channels], &self.b[place(self.b)..][..self.channels]);
            for at in (0..self.channels).step_by(8) {
                let (a, b) = (lanes.load_at(a, at), lanes.load_at(b, at));
                let value = if self.times { lanes.mul(a, b) } else { lanes.add(a, b) };
                lanes.store_at(self.act.apply_eight(lanes, value), out, at);
            }
        }
    }
}

/// The weights of a convolution (OHWI) for eight outputs at a time: for each eight, each place of the kernel and each
/// input the weights of those outputs. The last eight is filled up with zeros.
fn by_eights(filter: &[f32], [outputs, height, width, inputs]: [usize; 4]) -> Vec<f32> {
    let one = height * width * inputs;
    let mut out = Vec::with_capacity(outputs.next_multiple_of(8) * one);
    for first in (0..outputs).step_by(8) {
        for at in 0..one {
            out.extend((first..first + 8).map(|output| if output < outputs { filter[output * one + at] } else { 0. }));
        }
    }
    out
}

/// `start` plus the products of the numbers of each of eight pixels, or of the first one alone, with the weights of
/// eight outputs, added up one after the other. The eight sums are written out so that they stay in registers.
#[inline(always)]
fn products<L: Lanes>(
    lanes: L,
    start: L::Eight,
    pixels: &[f32],
    inputs: usize,
    weights: &[f32],
    eight: bool,
) -> [L::Eight; 8] {
    let [mut a, mut b, mut c, mut d] = [start; 4];
    let [mut e, mut f, mut g, mut h] = [start; 4];
    let weights = &weights.as_chunks::<8>().0[..inputs];
    if !eight {
        for (value, weights) in pixels[..inputs].iter().zip(weights) {
            a = lanes.add(a, lanes.mul(lanes.set(*value), lanes.load(weights)));
        }
        return [a, b, c, d, e, f, g, h];
    }
    let (first, second) = pixels[..8 * inputs].split_at(4 * inputs);
    let (first, second) = (Four::of(first, inputs), Four::of(second, inputs));
    for (input, weights) in weights.iter().enumerate() {
        let weights = lanes.load(weights);
        a = lanes.add(a, lanes.mul(lanes.set(first.0[input]), weights));
        b = lanes.add(b, lanes.mul(lanes.set(first.1[input]), weights));
        c = lanes.add(c, lanes.mul(lanes.set(first.2[input]), weights));
        d = lanes.add(d, lanes.mul(lanes.set(first.3[input]), weights));
        e = lanes.add(e, lanes.mul(lanes.set(second.0[input]), weights));
        f = lanes.add(f, lanes.mul(lanes.set(second.1[input]), weights));
        g = lanes.add(g, lanes.mul(lanes.set(second.2[input]), weights));
        h = lanes.add(h, lanes.mul(lanes.set(second.3[input]), weights));
    }
    [a, b, c, d, e, f, g, h]
}

/// Four pixels of `inputs` numbers each.
struct Four<'a>(&'a [f32], &'a [f32], &'a [f32], &'a [f32]);

impl<'a> Four<'a> {
    #[inline(always)]
    fn of(pixels: &'a [f32], inputs: usize) -> Self {
        let (left, right) = pixels.split_at(2 * inputs);
        let ((a, b), (c, d)) = (left.split_at(inputs), right.split_at(inputs));
        Self(a, b, &c[..inputs], &d[..inputs])
    }
}

/// A convolution, its weights laid out [`by_eights`].
struct Conv<'a> {
    input: Tensor<'a>,
    filter: Tensor<'a>,
    bias: &'a [f32],
    window: Window,
    act: Activation,
    out: &'a mut [f32],
    shape: [usize; 4],
}

impl Conv<'_> {
    /// One matrix product, the rows are pixels.
    #[inline(always)]
    fn pixel_by_pixel<L: Lanes>(self, lanes: L) {
        let (inputs, outputs) = (self.input.shape[3], self.filter.shape[0]);
        let pixels = self.out.len() / outputs;
        let mut done = 0;
        while done < pixels {
            let from = &self.input.data[done * inputs..];
            let to = &mut self.out[done * outputs..];
            let eight = pixels - done >= 8;
            for (weights, first) in self.filter.data.chunks_exact(8 * inputs).zip((0..outputs).step_by(8)) {
                let bias = lanes.load_at(self.bias, first);
                let sums = products(lanes, bias, from, inputs, weights, eight);
                for (sum, row) in sums.iter().zip(to.chunks_exact_mut(outputs)).take(if eight { 8 } else { 1 }) {
                    lanes.store_at(self.act.apply_eight(lanes, *sum), row, first);
                }
            }
            done += if eight { 8 } else { 1 };
        }
    }
}

impl Work for Conv<'_> {
    #[inline(always)]
    fn work<L: Lanes>(self, lanes: L) {
        let [_, height, width, inputs] = self.input.shape;
        let [outputs, kernel_h, kernel_w, _] = self.filter.shape;
        let window = self.window;
        if kernel_h == 1 && kernel_w == 1 && window.stride_h == 1 && window.stride_w == 1 {
            return self.pixel_by_pixel(lanes);
        }
        let down = Reach::new(height, kernel_h, window.stride_h, self.shape[1], window.same);
        let across = Reach::new(width, kernel_w, window.stride_w, self.shape[2], window.same);
        let one = 8 * inputs;
        for (index, row) in self.out.chunks_exact_mut(outputs).enumerate() {
            let (down, across) = (down.of(index / self.shape[2]), across.of(index % self.shape[2]));
            let kernels = self.filter.data.chunks_exact(kernel_h * kernel_w * one);
            for (weights, first) in kernels.zip((0..outputs).step_by(8)) {
                let mut sum = lanes.load_at(self.bias, first);
                for y in 0..down.len {
                    for x in 0..across.len {
                        let pixel = &self.input.data[((down.input + y) * width + across.input + x) * inputs..];
                        let weights = &weights[((down.kernel + y) * kernel_w + across.kernel + x) * one..][..one];
                        let part = products(lanes, lanes.set(0.), pixel, inputs, weights, false);
                        sum = lanes.add(sum, part[0]);
                    }
                }
                lanes.store_at(self.act.apply_eight(lanes, sum), row, first);
            }
        }
    }
}

/// Eight products of two rows, from `at` on.
#[inline(always)]
fn product<L: Lanes>(lanes: L, a: &[f32], b: &[f32], at: usize) -> L::Eight {
    lanes.mul(lanes.load_at(a, at), lanes.load_at(b, at))
}

struct Depthwise<'a> {
    input: Tensor<'a>,
    filter: Tensor<'a>,
    bias: &'a [f32],
    window: Window,
    act: Activation,
    out: &'a mut [f32],
    shape: [usize; 4],
}

impl Depthwise<'_> {
    /// Eight channels of one pixel from channel `first` on, or four times as many.
    #[inline(always)]
    fn channels<L: Lanes>(&self, lanes: L, first: usize, down: Part, across: Part, more: bool) -> [L::Eight; 4] {
        let ([_, _, width, channels], kernel_w) = (self.input.shape, self.filter.shape[2]);
        let mut a = lanes.load_at(self.bias, first);
        let (mut b, mut c, mut d) = (a, a, a);
        if more {
            b = lanes.load_at(self.bias, first + 8);
            c = lanes.load_at(self.bias, first + 16);
            d = lanes.load_at(self.bias, first + 24);
        }
        for y in 0..down.len {
            for x in 0..across.len {
                let pixel = &self.input.data[((down.input + y) * width + across.input + x) * channels..][..channels];
                let weights = (down.kernel + y) * kernel_w + across.kernel + x;
                let weights = &self.filter.data[weights * channels..][..channels];
                a = lanes.add(a, product(lanes, pixel, weights, first));
                if more {
                    b = lanes.add(b, product(lanes, pixel, weights, first + 8));
                    c = lanes.add(c, product(lanes, pixel, weights, first + 16));
                    d = lanes.add(d, product(lanes, pixel, weights, first + 24));
                }
            }
        }
        [a, b, c, d]
    }
}

impl Work for Depthwise<'_> {
    #[inline(always)]
    fn work<L: Lanes>(mut self, lanes: L) {
        let [_, height, width, channels] = self.input.shape;
        let [_, kernel_h, kernel_w, _] = self.filter.shape;
        let window = self.window;
        let down = Reach::new(height, kernel_h, window.stride_h, self.shape[1], window.same);
        let across = Reach::new(width, kernel_w, window.stride_w, self.shape[2], window.same);
        let out = std::mem::take(&mut self.out);
        for (index, row) in out.chunks_exact_mut(channels).enumerate() {
            let (down, across) = (down.of(index / self.shape[2]), across.of(index % self.shape[2]));
            let mut first = 0;
            while first < channels {
                let more = channels - first >= 32;
                for sum in &self.channels(lanes, first, down, across, more)[..if more { 4 } else { 1 }] {
                    lanes.store_at(self.act.apply_eight(lanes, *sum), row, first);
                    first += 8;
                }
            }
        }
    }
}

/// Where the windows of a convolution lie along one side of its input.
struct Reach {
    size: usize,
    kernel: usize,
    stride: usize,
    pad: usize,
}

/// The part of a window that lies inside the input: its first place in the kernel and in the input, and its length.
#[derive(Clone, Copy)]
struct Part {
    kernel: usize,
    input: usize,
    len: usize,
}

impl Reach {
    fn new(size: usize, kernel: usize, stride: usize, out: usize, same: bool) -> Self {
        let pad = if same { same_pad(size, kernel, stride, out) } else { 0 };
        Self { size, kernel, stride, pad }
    }

    /// The window of output `out`.
    fn of(&self, out: usize) -> Part {
        let first = out * self.stride;
        let (kernel, input) = (self.pad.saturating_sub(first), first.saturating_sub(self.pad));
        let len = self.kernel.saturating_sub(kernel).min(self.size.saturating_sub(input));
        Part { kernel, input, len }
    }
}

struct MeanHw<'a> {
    input: &'a [f32],
    shape: [usize; 4],
    out: &'a mut [f32],
}

impl Work for MeanHw<'_> {
    #[inline(always)]
    fn work<L: Lanes>(self, lanes: L) {
        let [_, height, width, channels] = self.shape;
        let count = lanes.set((height * width).max(1) as f32);
        for at in (0..channels).step_by(8) {
            let mut sum = lanes.set(0.);
            for pixel in self.input.chunks_exact(channels) {
                sum = lanes.add(sum, lanes.load_at(pixel, at));
            }
            lanes.store_at(lanes.div(sum, count), self.out, at);
        }
    }
}

fn average_pool(
    Tensor {
        data: input,
        shape: [_, ih, iw, c],
    }: Tensor<'_>,
    w: Window,
    fh: usize,
    fw: usize,
    act: Activation,
    out: &mut [f32],
    [_, oh, ow, _]: [usize; 4],
) {
    let pad_t = if w.same {
        same_pad(ih, fh, w.stride_h, oh)
    } else {
        0
    };
    let pad_l = if w.same {
        same_pad(iw, fw, w.stride_w, ow)
    } else {
        0
    };
    for oy in 0..oh {
        for ox in 0..ow {
            let row = &mut out[(oy * ow + ox) * c..(oy * ow + ox + 1) * c];
            row.fill(0.0);
            let mut count = 0usize;
            for ky in 0..fh {
                let Some(iy) = (oy * w.stride_h + ky)
                    .checked_sub(pad_t)
                    .filter(|&y| y < ih)
                else {
                    continue;
                };
                for kx in 0..fw {
                    let Some(ix) = (ox * w.stride_w + kx)
                        .checked_sub(pad_l)
                        .filter(|&x| x < iw)
                    else {
                        continue;
                    };
                    count += 1;
                    for (sum, x) in row
                        .iter_mut()
                        .zip(&input[(iy * iw + ix) * c..(iy * iw + ix + 1) * c])
                    {
                        *sum += x;
                    }
                }
            }
            let n = count.max(1) as f32;
            for value in row.iter_mut() {
                *value = act.apply(*value / n);
            }
        }
    }
}

/// TensorFlow Lite's `ComputeInterpolationValues`: the source position, its lower and upper neighbours.
fn interpolation(value: usize, scale: f32, half_pixel: bool, size: usize) -> (f32, usize, usize) {
    let scaled = if half_pixel {
        (value as f32 + 0.5) * scale - 0.5
    } else {
        value as f32 * scale
    };
    let lower = (scaled.floor().max(0.0) as usize).min(size - 1);
    let upper = (scaled.ceil().max(0.0) as usize).min(size - 1);
    (scaled, lower, upper)
}

struct ResizeBilinear<'a> {
    input: &'a [f32],
    shape: [usize; 4],
    align_corners: bool,
    half_pixel: bool,
    out: &'a mut [f32],
    to: [usize; 4],
}

impl Work for ResizeBilinear<'_> {
    #[inline(always)]
    fn work<L: Lanes>(self, lanes: L) {
        let ([_, ih, iw, channels], [_, oh, ow, _]) = (self.shape, self.to);
        let scale = |i: usize, o: usize| {
            if self.align_corners && o > 1 {
                (i - 1) as f32 / (o - 1) as f32
            } else {
                i as f32 / o as f32
            }
        };
        let (sy, sx) = (scale(ih, oh), scale(iw, ow));
        for (index, row) in self.out.chunks_exact_mut(channels).enumerate() {
            let (y, y0, y1) = interpolation(index / ow, sy, self.half_pixel, ih);
            let (x, x0, x1) = interpolation(index % ow, sx, self.half_pixel, iw);
            let (dy, dx) = (y - y0 as f32, x - x0 as f32);
            let corners = [(y0, 1. - dy, x0, 1. - dx), (y0, 1. - dy, x1, dx), (y1, dy, x0, 1. - dx), (y1, dy, x1, dx)];
            let corners = corners.map(|(y, down, x, across)| {
                (&self.input[(y * iw + x) * channels..][..channels], lanes.set(down), lanes.set(across))
            });
            for at in (0..channels).step_by(8) {
                let mut parts = [lanes.set(0.); 4];
                for (part, (pixel, down, across)) in parts.iter_mut().zip(&corners) {
                    *part = lanes.mul(lanes.mul(lanes.load_at(pixel, at), *down), *across);
                }
                let [a, b, c, d] = parts;
                lanes.store_at(lanes.add(lanes.add(lanes.add(a, b), c), d), row, at);
            }
        }
    }
}

/// MediaPipe's `Convolution2DTransposeBias`: a transposed convolution plus a bias. Its weights are laid out
/// [`by_eights`] with every place of the kernel as an output of its own.
struct TransposeBias<'a> {
    input: Tensor<'a>,
    filter: Tensor<'a>,
    bias: &'a [f32],
    window: Window,
    out: &'a mut [f32],
    shape: [usize; 4],
}

impl TransposeBias<'_> {
    /// Adds what a pixel of a row, or eight from `ix` on, give.
    #[inline(always)]
    fn spread<L: Lanes>(&mut self, lanes: L, (iy, ix): (usize, usize), [pad_t, pad_l]: [usize; 2], eight: bool) {
        let ([_, _, iw, inputs], [outputs, kh, kw, _]) = (self.input.shape, self.filter.shape);
        let [_, oh, ow, _] = self.shape;
        let pixels = &self.input.data[(iy * iw + ix) * inputs..];
        for (weights, first) in self.filter.data.chunks_exact(8 * inputs).zip((0..outputs * kh * kw).step_by(8)) {
            let sums = products(lanes, lanes.set(0.), pixels, inputs, weights, eight);
            for (pixel, sum) in sums.into_iter().enumerate().take(if eight { 8 } else { 1 }) {
                let mut values = [0.; 8];
                lanes.store(sum, &mut values);
                for (place, value) in (first..outputs * kh * kw).zip(values) {
                    let (output, ky, kx) = (place / (kh * kw), place / kw % kh, place % kw);
                    let oy = (iy * self.window.stride_h + ky).checked_sub(pad_t).filter(|y| *y < oh);
                    let ox = ((ix + pixel) * self.window.stride_w + kx).checked_sub(pad_l).filter(|x| *x < ow);
                    if let (Some(oy), Some(ox)) = (oy, ox) {
                        self.out[(oy * ow + ox) * outputs + output] += value;
                    }
                }
            }
        }
    }
}

impl Work for TransposeBias<'_> {
    #[inline(always)]
    fn work<L: Lanes>(mut self, lanes: L) {
        let ([_, ih, iw, _], [outputs, kh, kw, _]) = (self.input.shape, self.filter.shape);
        let [_, oh, ow, _] = self.shape;
        let window = self.window;
        let pad = |i: usize, k: usize, s: usize, o: usize| {
            if window.same { (((i - 1) * s + k).saturating_sub(o)) / 2 } else { 0 }
        };
        let pads = [pad(ih, kh, window.stride_h, oh), pad(iw, kw, window.stride_w, ow)];
        for pixel in self.out.chunks_exact_mut(outputs) {
            pixel.copy_from_slice(self.bias);
        }
        for iy in 0..ih {
            let mut ix = 0;
            while ix < iw {
                let eight = iw - ix >= 8;
                self.spread(lanes, (iy, ix), pads, eight);
                ix += if eight { 8 } else { 1 };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lanes::tests::both_ways;
    use crate::webp::tests::Random;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Instant;

    #[test]
    fn half_floats_widen_exactly() {
        assert_eq!(half_to_f32(0x3c00), 1.0);
        assert_eq!(half_to_f32(0xc000), -2.0);
        assert_eq!(half_to_f32(0x3555), 0.333_251_95);
        assert_eq!(half_to_f32(0x0001), 5.960_464_5e-8);
        assert_eq!(half_to_f32(0x7c00), f32::INFINITY);
        assert_eq!(half_to_f32(0x8000).to_bits(), (-0.0f32).to_bits());
    }

    #[test]
    fn junk_is_refused_without_panicking() {
        assert!(Model::parse(b"").is_err());
        assert!(Model::parse(b"\x10\0\0\0TFL3").is_err());
        let mut noise = vec![0u8; 4096];
        let mut state = 7u32;
        for byte in &mut noise {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *byte = (state >> 16) as u8;
        }
        noise[4..8].copy_from_slice(b"TFL3");
        assert!(Model::parse(&noise).is_err());
    }

    #[test]
    fn same_padding_puts_the_odd_pixel_last() {
        assert_eq!(conv_out(4, 3, 2, true), Some(2));
        assert_eq!(same_pad(4, 3, 2, 2), 0);
        assert_eq!(same_pad(3, 3, 2, 2), 1);
        assert_eq!(same_pad(5, 3, 2, 3), 1);
        assert_eq!(conv_out(16, 16, 16, false), Some(1));
    }

    #[test]
    fn a_strided_conv_matches_a_hand_sum() {
        // 1x3x3x1 input 1..9, one 3x3 filter of ones, stride 2 SAME: 2x2 outputs, one padding pixel before each axis.
        let input: Vec<f32> = (1..=9).map(|v| v as f32).collect();
        let filter = vec![1.0; 9];
        let mut out = vec![0.0; 4];
        lanes::run(Conv {
            input: Tensor {
                data: &input,
                shape: [1, 3, 3, 1],
            },
            filter: Tensor {
                data: &by_eights(&filter, [1, 3, 3, 1]),
                shape: [1, 3, 3, 1],
            },
            bias: &[0.5],
            window: Window {
                stride_h: 2,
                stride_w: 2,
                same: true,
            },
            act: Activation::None,
            out: &mut out,
            shape: [1, 2, 2, 1],
        });
        assert_eq!(out, vec![12.5, 16.5, 24.5, 28.5]);
    }

    #[test]
    fn transpose_bias_spreads_each_pixel_over_its_block() {
        let input = vec![1.0, 2.0];
        let filter = vec![1.0, 10.0, 100.0, 1000.0];
        let mut out = vec![0.0; 8];
        lanes::run(TransposeBias {
            input: Tensor {
                data: &input,
                shape: [1, 1, 2, 1],
            },
            filter: Tensor {
                data: &by_eights(&filter, [4, 1, 1, 1]),
                shape: [1, 2, 2, 1],
            },
            bias: &[0.25],
            window: Window {
                stride_h: 2,
                stride_w: 2,
                same: true,
            },
            out: &mut out,
            shape: [1, 2, 4, 1],
        });
        assert_eq!(
            out,
            vec![1.25, 10.25, 2.25, 20.25, 100.25, 1000.25, 200.25, 2000.25]
        );
    }

    /// One output after the other, each a sum over its window.
    #[test]
    fn every_kernel_gives_what_it_gives_number_by_number() {
        let mut random = Random(4);
        for round in 0..300 {
            let mut numbers = |count: usize| -> Vec<f32> {
                (0..count).map(|_| (random.below(20_001) as f32 - 10_000.0) / 3_000.0).collect()
            };
            let mut pick = Random(round);
            let [ih, iw] = [1 + pick.below(12), 1 + pick.below(20)];
            let [inputs, outputs] = [1 + pick.below(40), 1 + pick.below(40)];
            let [kh, kw] = if round % 2 == 0 { [1, 1] } else { [1 + pick.below(ih.min(5)), 1 + pick.below(iw.min(5))] };
            let window = Window {
                stride_h: 1 + pick.below(2),
                stride_w: 1 + pick.below(2),
                same: pick.below(2) == 0,
            };
            let act = [Activation::None, Activation::Relu, Activation::Relu6][pick.below(3)];
            let input = numbers(ih * iw * inputs);
            let tensor = |data, shape| Tensor { data, shape };
            let (oh, ow) = (
                conv_out(ih, kh, window.stride_h, window.same).unwrap(),
                conv_out(iw, kw, window.stride_w, window.same).unwrap(),
            );
            // Where a window starts, and the sum over it by the weights that `weight` gives for a place.
            let pads = [same_pad(ih, kh, window.stride_h, oh), same_pad(iw, kw, window.stride_w, ow)];
            let pads = pads.map(|pad| if window.same { pad as isize } else { 0 });
            let places = |oy: usize, ox: usize| {
                let first = [(oy * window.stride_h) as isize - pads[0], (ox * window.stride_w) as isize - pads[1]];
                (0..kh * kw).filter_map(move |place| {
                    let (y, x) = (first[0] + (place / kw) as isize, first[1] + (place % kw) as isize);
                    let inside = (0..ih as isize).contains(&y) && (0..iw as isize).contains(&x);
                    inside.then(|| (place, (y as usize * iw + x as usize) * inputs))
                })
            };
            let same = |ours: &[f32], theirs: &[f32], what: &str| {
                let same = ours.iter().zip(theirs).all(|(a, b)| a.to_bits() == b.to_bits() || (*a == 0. && *b == 0.));
                assert!(same && ours.len() == theirs.len(), "{what}, round {round}");
            };

            let (filter, bias) = (numbers(outputs * kh * kw * inputs), numbers(outputs));
            let one = kh == 1 && kw == 1 && window.stride_h == 1 && window.stride_w == 1;
            let mut wanted = Vec::new();
            for at in 0..oh * ow {
                for (output, bias) in bias.iter().enumerate() {
                    let mut sum = *bias;
                    for (place, pixel) in places(at / ow, at % ow) {
                        let weights = &filter[(output * kh * kw + place) * inputs..][..inputs];
                        let products = input[pixel..].iter().zip(weights).map(|(x, k)| x * k);
                        // A single place adds straight to the bias.
                        sum = if one {
                            products.fold(sum, |sum, part| sum + part)
                        } else {
                            sum + products.fold(0., |sum, part| sum + part)
                        };
                    }
                    wanted.push(act.apply(sum));
                }
            }
            let laid_out = by_eights(&filter, [outputs, kh, kw, inputs]);
            both_ways(|| {
                let mut out = vec![9.; wanted.len()];
                lanes::run(Conv {
                    input: tensor(&input, [1, ih, iw, inputs]),
                    filter: tensor(&laid_out, [outputs, kh, kw, inputs]),
                    bias: &bias,
                    window,
                    act,
                    out: &mut out,
                    shape: [1, oh, ow, outputs],
                });
                same(&out, &wanted, "convolution");
            });

            let (filter, bias) = (numbers(kh * kw * inputs), numbers(inputs));
            let mut wanted = Vec::new();
            for at in 0..oh * ow {
                for (channel, bias) in bias.iter().enumerate() {
                    let sum = places(at / ow, at % ow).fold(*bias, |sum, (place, pixel)| {
                        sum + input[pixel + channel] * filter[place * inputs + channel]
                    });
                    wanted.push(act.apply(sum));
                }
            }
            both_ways(|| {
                let mut out = vec![9.; wanted.len()];
                lanes::run(Depthwise {
                    input: tensor(&input, [1, ih, iw, inputs]),
                    filter: tensor(&filter, [1, kh, kw, inputs]),
                    bias: &bias,
                    window,
                    act,
                    out: &mut out,
                    shape: [1, oh, ow, inputs],
                });
                same(&out, &wanted, "depthwise convolution");
            });

            let (filter, bias) = (numbers(outputs * kh * kw * inputs), numbers(outputs));
            let sides = [(ih, kh, window.stride_h), (iw, kw, window.stride_w)];
            let [oh, ow] =
                sides.map(|(size, kernel, stride)| transpose_out(size, kernel, stride, window.same).unwrap());
            let pads = [(sides[0], oh), (sides[1], ow)].map(|((size, kernel, stride), out)| {
                if window.same { ((size - 1) * stride + kernel).saturating_sub(out) / 2 } else { 0 }
            });
            let mut wanted = bias.repeat(oh * ow);
            for (at, pixel) in input.chunks_exact(inputs).enumerate() {
                for (weights, place) in filter.chunks_exact(inputs).zip(0..) {
                    let (output, ky, kx) = (place / (kh * kw), place / kw % kh, place % kw);
                    let oy = (at / iw * window.stride_h + ky).wrapping_sub(pads[0]);
                    let ox = (at % iw * window.stride_w + kx).wrapping_sub(pads[1]);
                    if oy < oh && ox < ow {
                        let sum = pixel.iter().zip(weights).fold(0., |sum, (x, k)| sum + x * k);
                        wanted[(oy * ow + ox) * outputs + output] += sum;
                    }
                }
            }
            let laid_out = by_eights(&filter, [outputs * kh * kw, 1, 1, inputs]);
            both_ways(|| {
                let mut out = vec![9.; wanted.len()];
                lanes::run(TransposeBias {
                    input: tensor(&input, [1, ih, iw, inputs]),
                    filter: tensor(&laid_out, [outputs, kh, kw, inputs]),
                    bias: &bias,
                    window,
                    out: &mut out,
                    shape: [1, oh, ow, outputs],
                });
                // The numbers for one place come in another order when windows overlap.
                if kh <= window.stride_h && kw <= window.stride_w {
                    same(&out, &wanted, "transposed convolution");
                }
                assert!(out.iter().zip(&wanted).all(|(a, b)| (a - b).abs() < 0.01), "round {round}");
            });

            let mean: Vec<f32> = (0..inputs)
                .map(|channel| {
                    let sum = input.iter().skip(channel).step_by(inputs).fold(0., |sum, value| sum + value);
                    sum / (ih * iw) as f32
                })
                .collect();
            both_ways(|| {
                let mut out = vec![9.; inputs];
                lanes::run(MeanHw { input: &input, shape: [1, ih, iw, inputs], out: &mut out });
                same(&out, &mean, "mean");
                let mut out = vec![9.; input.len()];
                lanes::run(HardSwish { input: &input, out: &mut out });
                let wanted: Vec<f32> = input.iter().map(|x| x * (x + 3.0).clamp(0.0, 6.0) / 6.0).collect();
                same(&out, &wanted, "hard swish");
                for times in [false, true] {
                    let value = |x: f32, y: f32| act.apply(if times { x * y } else { x + y });
                    let wanted: Vec<f32> = input.iter().zip(mean.iter().cycle()).map(|(x, y)| value(*x, *y)).collect();
                    lanes::run(Binary { a: &input, b: &mean, out: &mut out, channels: inputs, times, act });
                    same(&out, &wanted, "one value a channel");
                }
            });
        }
    }

    #[test]
    fn half_pixel_resize_keeps_edges_and_interpolates_inside() {
        let input = vec![0.0, 4.0];
        let mut out = vec![0.0; 4];
        lanes::run(ResizeBilinear {
            input: &input,
            shape: [1, 1, 2, 1],
            align_corners: false,
            half_pixel: true,
            out: &mut out,
            to: [1, 1, 4, 1],
        });
        assert_eq!(out, vec![0.0, 1.0, 3.0, 4.0]);
    }

    #[test]
    fn both_bundled_models_load_and_run() {
        for (name, input) in [
            ("selfie_segmentation_landscape.tflite", (144, 256)),
            ("selfie_segmentation.tflite", (256, 256)),
        ] {
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../app/assets/models")
                .join(name);
            let bytes = std::fs::read(path).expect(name);
            let model = Model::parse(&bytes).expect(name);
            assert_eq!(model.input_size(), input, "{name}");
            assert_eq!(model.output_size(), input, "{name}");
            let mut interpreter = Interpreter::new(Arc::new(model));
            let (h, w) = input;
            // A grey room with a skin-coloured disc in the middle.
            let mut rgb = vec![0.0f32; h * w * 3];
            for y in 0..h {
                for x in 0..w {
                    let (dx, dy) = (x as f32 - w as f32 / 2.0, y as f32 - h as f32 * 0.55);
                    let inside = dx * dx + dy * dy < (h as f32 * 0.3).powi(2);
                    let colour = if inside {
                        [0.85, 0.65, 0.55]
                    } else {
                        [0.35, 0.37, 0.4]
                    };
                    rgb[(y * w + x) * 3..(y * w + x) * 3 + 3].copy_from_slice(&colour);
                }
            }
            let started = Instant::now();
            let mask = interpreter.run(&rgb).to_vec();
            let first = started.elapsed();
            let started = Instant::now();
            let again = interpreter.run(&rgb).to_vec();
            eprintln!(
                "{name}: first run {first:?}, second {:?}",
                started.elapsed()
            );
            assert_eq!(mask.len(), h * w);
            assert!(
                mask.iter().all(|v| (0.0..=1.0).contains(v)),
                "{name} gives probabilities"
            );
            assert_eq!(mask, again, "{name} is deterministic");
        }
    }
}
