"""Turns `dpdfnet2_48khz_hr.onnx` (https://huggingface.co/Ceva-IP/DPDFNet, Apache-2.0) into `dpdfnet2_48khz_hr.bin`,
the weights in the order `src/net.rs` reads them.

    python convert.py dpdfnet2_48khz_hr.onnx dpdfnet2_48khz_hr.bin

The file starts with the 481 + 96 starting values of the two running norms as little-endian f32; every weight after
them is a little-endian f16. A matrix is stored input by input, each with its row of outputs. A GRU's gates are stored
reset, update, new.
"""
import struct
import sys

import numpy as np


def fields(data):
    at = 0

    def varint():
        nonlocal at
        value = shift = 0
        while True:
            byte = data[at]
            at += 1
            value |= (byte & 127) << shift
            shift += 7
            if byte < 128:
                return value

    while at < len(data):
        key = varint()
        number, kind = key >> 3, key & 7
        if kind == 0:
            yield number, varint()
        else:
            size = {1: 8, 5: 4}.get(kind)
            if size is None:
                size = varint()
            yield number, data[at:at + size]
            at += size


def varints(data):
    if isinstance(data, int):
        return [data]
    out, value, shift = [], 0, 0
    for byte in data:
        value |= (byte & 127) << shift
        shift += 7
        if byte < 128:
            out.append(value)
            value = shift = 0
    return out


def tensor(data):
    dims, kind, raw, name, floats = [], 0, None, "", []
    for number, value in fields(data):
        if number == 1:
            dims += varints(value)
        elif number == 2:
            kind = value
        elif number == 4:
            floats.append(np.frombuffer(value, "<f4"))
        elif number == 8:
            name = value.decode()
        elif number == 9:
            raw = value
    if kind != 1:
        return name, None
    values = np.frombuffer(raw, "<f4") if raw is not None else np.concatenate(floats)
    return name, values.reshape(dims)


def load(path):
    nodes, weights, meta = [], {}, {}
    for number, value in fields(open(path, "rb").read()):
        if number == 14:
            entry = dict(fields(value))
            meta[entry[1].decode()] = entry.get(2, b"").decode()
        if number != 7:
            continue
        for part, body in fields(value):
            if part == 1:
                inputs = [v.decode() for n, v in fields(body) if n == 1]
                outputs = [v.decode() for n, v in fields(body) if n == 2]
                op = b"".join(v for n, v in fields(body) if n == 4).decode()
                nodes.append((op, inputs, outputs))
            elif part == 5:
                name, values = tensor(body)
                if values is not None:
                    weights[name] = values
    return nodes, weights, meta


def main(source, target):
    nodes, weights, meta = load(source)
    out = bytearray()
    for key, count in (("erb_norm_init", 481), ("spec_norm_init", 96)):
        values = [float(v) for v in meta[key].split(",")]
        assert len(values) == count
        out += struct.pack(f"<{count}f", *values)

    def put(what, values):
        nonlocal out
        print(f"{what:40} {list(values.shape)}")
        out += values.astype("<f2").tobytes()

    def bias_after(name):
        """The weight added to a MatMul's output, past the reshapes between them."""
        while True:
            op, inputs, outputs = next(n for n in nodes if name in n[1])
            if op == "Add":
                return next(weights[i] for i in inputs if i in weights)
            assert op in ("Squeeze", "Reshape"), op
            name = outputs[0]

    for op, inputs, outputs in nodes:
        name = outputs[0].replace("/model/", "").replace("_output_0", "") if outputs else ""
        held = [weights[i] for i in inputs if i in weights]
        if op == "Conv":
            kernel = held[0]
            made, taken = kernel.shape[:2]
            if taken == 1 and made == 64 and kernel.shape[2] == 1:
                put(name + " depthwise", kernel.reshape(64, -1).T)
            else:
                put(name, kernel.reshape(made, -1).T)
            if len(held) > 1:
                put(name + " bias", held[1])
        elif op == "GRU":
            assert not held[3].any(), "the first hidden state is zero"
            order = [1, 0, 2]
            for side in range(2):
                for matrix in held[:2]:
                    put(name, matrix[side].reshape(3, 64, 64)[order].reshape(192, 64).T)
                both = held[2][side].reshape(2, 3, 64)[:, order]
                put(name + " bias", both.reshape(2, 192))
        elif op == "Gemm":
            put(name, held[0].T)
            put(name + " bias", held[1])
        elif op == "MatMul":
            put(name, held[0])
            put(name + " bias", bias_after(outputs[0]))
        elif op == "LayerNormalization":
            put(name, held[0])
            put(name + " bias", held[1])
    open(target, "wb").write(out)
    print(len(out), "bytes")


if __name__ == "__main__":
    main(*sys.argv[1:])
