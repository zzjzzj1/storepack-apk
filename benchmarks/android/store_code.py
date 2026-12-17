"""Build the unsigned ZIP STORED benchmark variant from a trusted, single-disk APK."""
import argparse
from pathlib import Path
import shutil
import struct
import tempfile
import zipfile


def require(condition, message):
    if not condition:
        raise ValueError(message)


def u16(data, offset):
    return struct.unpack_from("<H", data, offset)[0]


def u32(data, offset):
    return struct.unpack_from("<I", data, offset)[0]


def put_size(data, offset, value):
    require(0 <= value < 0xffffffff, "ZIP64 is not supported by this fixture generator")
    struct.pack_into("<I", data, offset, value)


def copy_n(src, dst, size):
    require(size >= 0, "Overlapping ZIP records")
    while size:
        block = src.read(min(size, 1 << 20))
        require(block, "Unexpected end of ZIP")
        dst.write(block)
        size -= len(block)


def is_code(item):
    return item.filename.lower().endswith((".dex", ".so"))


def set_stored(header, flags_offset):
    # Options 1 and 2 only apply to DEFLATE. Preserve bit 3 (data descriptor).
    flags = u16(header, flags_offset) & ~6
    struct.pack_into("<HH", header, flags_offset, flags, zipfile.ZIP_STORED)


def convert(src, dst):
    """Preserve entry order, non-code payloads and gaps, without signing the output."""
    with zipfile.ZipFile(src) as z, src.open("rb") as raw:
        entries = z.infolist()
        ordered = sorted(entries, key=lambda item: item.header_offset)
        require(ordered and len(ordered) < 65535, "Expected a nonempty ZIP32 APK")
        copy_n(raw, dst, ordered[0].header_offset)
        offsets = {}
        for index, entry in enumerate(ordered):
            pos = entry.header_offset
            end = (ordered[index + 1].header_offset if index + 1 < len(ordered) else z.start_dir)
            require(raw.tell() == pos and pos not in offsets, "Unexpected local ZIP offset")
            offsets[pos] = dst.tell()
            if not is_code(entry) or entry.compress_type == zipfile.ZIP_STORED:
                copy_n(raw, dst, end - pos)
                continue
            require(entry.compress_type == zipfile.ZIP_DEFLATED and not (entry.flag_bits & 1),
                    f"Unsupported code entry {entry.filename}")
            header = bytearray(raw.read(30))
            require(header[:4] == b"PK\x03\x04" and u16(header, 8) == 8, "Bad local header")
            set_stored(header, 6)
            descriptor = bool(entry.flag_bits & 8)
            if not descriptor or u32(header, 18):
                put_size(header, 18, entry.file_size)
            dst.write(header)
            copy_n(raw, dst, u16(header, 26) + u16(header, 28))
            begin = dst.tell()
            # zipfile verifies CRC while reading the expanded payload.
            with z.open(entry) as payload:
                shutil.copyfileobj(payload, dst, 1 << 20)
            require(dst.tell() - begin == entry.file_size, "Unexpected code length")
            raw.seek(entry.compress_size, 1)
            if descriptor:
                data = bytearray(raw.read(12))
                if data[:4] == b"PK\x07\x08":
                    dst.write(data[:4])
                    data = data[4:] + raw.read(4)
                require(struct.unpack("<III", data) == (entry.CRC, entry.compress_size,
                                                         entry.file_size), "Bad descriptor")
                put_size(data, 4, entry.file_size)
                dst.write(data)
            copy_n(raw, dst, end - raw.tell())
        central = dst.tell()
        require(raw.tell() == z.start_dir, "Inconsistent central directory")
        for entry in entries:
            record = bytearray(raw.read(46))
            require(record[:4] == b"PK\x01\x02" and u32(record, 42) == entry.header_offset,
                    "Expected a plain ZIP32 central directory")
            if is_code(entry) and entry.compress_type == zipfile.ZIP_DEFLATED:
                set_stored(record, 8)
                put_size(record, 20, entry.file_size)
            put_size(record, 42, offsets[entry.header_offset])
            dst.write(record)
            copy_n(raw, dst, sum(u16(record, i) for i in (28, 30, 32)))
        tail = bytearray(raw.read())
        require(tail[:4] == b"PK\x05\x06" and u32(tail, 16) == z.start_dir,
                "Expected single-disk ZIP32 end record")
        put_size(tail, 16, central)
        dst.write(tail)
        expected = src.stat().st_size + sum(e.file_size - e.compress_size
                                             for e in entries if is_code(e))
        require(dst.tell() == expected, "Unexpected fixture size")
    dst.seek(0)
    with zipfile.ZipFile(dst) as output:
        require(len(output.infolist()) == len(entries), "Missing entries")
        for a, b in zip(entries, output.infolist()):
            method = zipfile.ZIP_STORED if is_code(a) else a.compress_type
            require((a.filename, a.CRC, a.file_size, method) ==
                    (b.filename, b.CRC, b.file_size, b.compress_type), a.filename)


def make(source, output):
    with tempfile.TemporaryFile(dir=output.parent) as tmp:
        convert(source, tmp)
        tmp.seek(0)
        with output.open("xb") as out:
            shutil.copyfileobj(tmp, out, 1 << 20)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    make(args.source, args.output)
