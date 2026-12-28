"""Turns the keyword spotting model `sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01`
(https://github.com/k2-fsa/sherpa-onnx/releases/tag/kws-models, Apache-2.0) into `clip_that.bin`: the weights in the
order `src/net.rs` reads them, and the phrases as `src/search.rs` reads them.

    python convert.py <folder of the unpacked model> clip_that.bin

Everything is a little-endian f16; whole numbers up to 2048 are exact in one. A matrix is stored input by input, each
with its row of outputs. The model's decoder is not in the file: the search only ever asks it about the places in the
phrases, so its answers for those are.
"""
import importlib.util
import os
import sys

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location(
    "onnx_reader", os.path.join(HERE, "..", "..", "dc-denoise", "model", "convert.py")
)
reader = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(reader)

# What the model writes for the phrases, in quiet, in noise and in several accents. One of each column, in order; the
# empty one is "grave clip that". It also writes CLIFF for "clip", and AT for "that": they are left out, for it writes them
# as well where "cord" is all that was said after "grave", and for the Turkish "klip at".
PHRASE = [
    ["GRAVE", "GRIEVE", "GRIEF"],
    ["CORD", "COURT", "GORD", ""],
    ["CLIP", "CLIPPED", "CLEAP", "GLEAP", "GLIP"],
    ["THAT", "IT", "DEBT", "DID", "DEAD"],
]
# Frames a chunk has, frames of the past, and half the convolution kernel of each layer.
LAYERS = [(16, 64, 15), (8, 32, 15), (4, 16, 7), (2, 8, 7), (4, 16, 7), (8, 32, 15)]


def tokens(word, ids):
    """A word's tokens: the pair that comes first in the vocabulary is joined first."""
    parts = ["\u2581"] + list(word)
    while True:
        pairs = [(ids[a + b], i) for i, (a, b) in enumerate(zip(parts, parts[1:])) if a + b in ids]
        if not pairs:
            return [ids[part] for part in parts]
        i = min(pairs)[1]
        parts[i:i + 2] = [parts[i] + parts[i + 1]]


def graph(ids):
    """The phrases as places joined by tokens. A place is known by the two tokens before it, all the decoder looks at;
    the first is the start. An arc's last number says what it belongs to: 0 the name, 1 the command's first token after
    the whole name, 2 the same after "grave" alone, 3 the rest of the command."""
    start = (-1, 0)
    contexts, places, arcs, front = [start], {}, [], [0]
    grave = []
    for column, words in enumerate(PHRASE):
        after = []
        for place in front:
            for word in words:
                at, spelled = place, tokens(word, ids) if word else []
                for i, token in enumerate(spelled):
                    context = (contexts[at][1], token)
                    last = i == len(spelled) - 1
                    key = (column, context) if last else (column, word, i, context)
                    if key not in places:
                        places[key] = len(contexts)
                        contexts.append(context)
                    part = 0 if column < 2 else 3 if i or column > 2 else 2 if place in grave else 1
                    if (at, places[key], token, part) not in arcs:
                        arcs.append((at, places[key], token, part))
                    at = places[key]
                if at not in after:
                    after.append(at)
        front = after
        if column == 0:
            grave = after
    return contexts, arcs, front


def distances(reach):
    """The table of distances in time (`CompactRelPositionalEncoding`): 48 values for each from 1 - reach to reach - 1."""
    x = np.arange(1 - reach, reach, dtype=np.float64)
    root = np.sqrt(48)
    squeezed = root * np.sign(x) * (np.log(np.abs(x) + root) - np.log(root))
    angles = np.arctan(squeezed / (48 / (2 * np.pi)))[:, None] * np.arange(1, 25)
    table = np.stack([np.cos(angles), np.sin(angles)], 2).reshape(-1, 48)
    table[:, -1] = 1
    return table


def main(folder, target):
    def load(part):
        nodes, weights, _ = reader.load(os.path.join(folder, f"{part}-epoch-12-avg-2-chunk-16-left-64.onnx"))
        return nodes, weights

    nodes, weights = load("encoder")
    out = bytearray()

    def put(what, values):
        nonlocal out
        values = np.asarray(values, np.float32)
        print(f"{what:44} {list(values.shape)}")
        assert np.abs(values).max() < 65504
        out += values.astype("<f2").tobytes()

    def matrix(name):
        """The matrix of the MatMul whose result the bias `name` is added to."""
        made = next(i for op, inputs, _ in nodes if op == "Add" and name in inputs for i in inputs if i != name)
        inputs = next(inputs for op, inputs, outputs in nodes if op == "MatMul" and made in outputs)
        return weights[inputs[1]]

    def linear(name):
        put(name, matrix(name + ".bias"))
        put(name + " bias", weights[name + ".bias"])

    embed = "encoder_embed."
    for part in ("conv.0", "conv.4", "conv.7"):
        kernel = weights[embed + part + ".weight"]
        # Inputs by time, then frequency, then channel.
        put(part, kernel.transpose(0, 2, 3, 1).reshape(kernel.shape[0], -1).T)
        put(part + " bias", weights[embed + part + ".bias"])
    put("depthwise", weights[embed + "convnext.depthwise_conv.weight"].reshape(128, 49).T)
    put("depthwise bias", weights[embed + "convnext.depthwise_conv.bias"])
    for part in ("convnext.pointwise_conv1", "convnext.pointwise_conv2"):
        put(part, weights[embed + part + ".weight"][:, :, 0, 0].T)
        put(part + " bias", weights[embed + part + ".bias"])
    put("out", matrix(embed + "out.bias").reshape(128, 19, 128).transpose(1, 0, 2).reshape(2432, 128))
    put("out bias", weights[embed + "out.bias"])
    put("out norm", weights[embed + "out_norm.bias"])
    put("out norm scale", np.exp(weights[embed + "out_norm.log_scale"]).reshape(1))

    positions = distances(1000)
    # The matrices without a bias, in the order of the layers: positions, then the edges of the two convolutions.
    unbiased = [weights[i[1]] for op, i, _ in nodes if op == "MatMul" and i[1] in weights and weights[i[1]].shape[0] == 48
                and weights[i[1]].shape[1] in (16, 32)]
    edges = [weights[i[0]] for op, i, _ in nodes if op == "Slice" and i[0] in weights and weights[i[0]].ndim == 2]
    assert len(unbiased) == 6 and len(edges) == 24
    for n, (now, past, half) in enumerate(LAYERS):
        base = f"encoder.encoders.{n}." + ("" if n == 0 else "encoder.") + "layers.0."
        if n:
            bias = np.exp(weights[f"encoder.encoders.{n}.downsample.bias"])
            put(f"{n} downsample", bias / bias.sum())
        linear(base + "self_attn_weights.in_proj")
        middle = positions.shape[0] // 2
        put("positions", positions[middle + 1 - now - past:middle + now] @ unbiased[n])
        for part in (1, 2, 3):
            linear(base + f"feed_forward{part}.in_proj")
            linear(base + f"feed_forward{part}.out_proj")
        linear(base + "nonlin_attention.in_proj")
        linear(base + "nonlin_attention.out_proj")
        for part in (1, 2):
            linear(base + f"self_attn{part}.in_proj")
            linear(base + f"self_attn{part}.out_proj")
        for part in (1, 2):
            conv = base + f"conv_module{part}."
            linear(conv + "in_proj")
            for kind, size in (("causal", half + 1), ("chunkwise", 2 * half + 1)):
                kernel = weights[conv + f"depthwise_conv.{kind}_conv.weight"]
                assert kernel.shape == (128, 1, size)
                put(kind, kernel[:, 0].T)
                put(kind + " bias", weights[conv + f"depthwise_conv.{kind}_conv.bias"])
            left, right = edges[4 * n + 2 * part - 2:4 * n + 2 * part]
            put("edge", (1 + left[:, :now] + right[:, -now:]).T)
            linear(conv + "out_proj")
        put("bypass mid", weights[base + "bypass_mid.bypass_scale"])
        put("norm", weights[base + "norm.bias"])
        put("norm scale", np.exp(weights[base + "norm.log_scale"]).reshape(1))
        put("bypass", weights[base + "bypass.bypass_scale"])
        if n:
            put("combine", weights[f"encoder.encoders.{n}.out_combiner.bypass_scale"])
    bias = np.exp(weights["encoder.downsample_output.bias"])
    put("downsample", bias / bias.sum())
    linear("encoder_proj")

    _, joiner = load("joiner")
    put("joiner", joiner["output_linear.weight"].T)
    put("joiner bias", joiner["output_linear.bias"])

    ids = {}
    for line in open(os.path.join(folder, "tokens.txt"), encoding="utf-8"):
        name, number = line.rsplit(maxsplit=1)
        ids[name] = int(number)
    contexts, arcs, ends = graph(ids)
    _, decoder = load("decoder")
    embedding, kernel = decoder["decoder.embedding.weight"], decoder["decoder.conv.weight"]
    answers = []
    for context in contexts:
        two = np.stack([embedding[token] if token >= 0 else np.zeros(320) for token in context], 1)
        groups = np.einsum("goik,gik->go", kernel.reshape(80, 4, 4, 2), two.reshape(80, 4, 2)).reshape(320)
        answers.append(decoder["decoder_proj.weight"] @ np.maximum(groups, 0) + decoder["decoder_proj.bias"])
    put("places, arcs, ends", [len(contexts), len(arcs), len(ends)])
    put("places", answers)
    put("arcs", arcs)
    put("ends", ends)
    open(target, "wb").write(out)
    print(len(out), "bytes")


if __name__ == "__main__":
    main(*sys.argv[1:])
