"""ELF 体积拆解：段、符号和来源。只读文件，不运行它们，也不依赖 binutils。

由 `footprint.py size` 调用。读不出来源的部分单独列出，不分摊给别人。
"""

import hashlib
import re
import struct
import zlib
from collections import defaultdict
from pathlib import Path

SHT_SYMTAB, SHT_NOTE, SHT_NOBITS, SHT_DYNAMIC = 2, 7, 8, 6
SHF_ALLOC, SHF_EXECINSTR = 0x2, 0x4
STT_OBJECT, STT_FUNC = 1, 2
MACHINES = {3: "i686", 40: "armv7", 62: "x86_64", 183: "aarch64", 243: "riscv64"}

# 去掉也不影响运行的段：只服务于调试和归因，应当另存而不是丢弃。
SEPARABLE = re.compile(r"^\.(symtab|strtab|debug_|zdebug_)")
UNWIND = {".eh_frame", ".eh_frame_hdr", ".gcc_except_table", ".ARM.exidx", ".ARM.extab"}
RELOCATION = re.compile(r"^\.(rela?|relr)\.")

# v0 符号按出现顺序写出涉及的 crate：定义处在前，泛型实参随后，最后是实例化它的 crate。
V0_CRATE = re.compile(r"Cs[0-9A-Za-z]+_(\d+)_?")
LEGACY_CRATE = re.compile(r"^_ZN(?:\d+_\$LT\$)?(\d+)([A-Za-z_][A-Za-z0-9_]*)")
# 这些 crate 的代码大多是替别人实例化的泛型，算到第一个被服务的 crate 头上才有用。
GENERIC_HOSTS = {
    "core", "alloc", "std", "hashbrown", "tokio", "futures_util", "futures_core", "tracing",
    "serde", "serde_core", "serde_json",
}
C_SOURCES = [
    (re.compile(r"^(lj_|lua|LJ_)"), "luajit (C)"),
    (
        re.compile(
            r"^(aws_lc|AWS_LC|bn_|BN_|ec_|EC_|EVP_|RSA_|SHA|sha|aes|p256|p384|p521|ml_kem|ml_dsa"
            r"|mlk|mld|x25519|ed25519|curve25519|fiat_|gcm_|chacha20_poly1305|md5|CRYPTO_)"
        ),
        "aws-lc (C)",
    ),
    (re.compile(r"^blake3_"), "blake3 (C)"),
]


class NotElf(ValueError):
    pass


def _string(table, offset):
    end = table.index(b"\0", offset)
    return table[offset:end].decode("utf-8", "replace")


class Elf:
    def __init__(self, path):
        self.path = Path(path)
        self.data = self.path.read_bytes()
        if self.data[:4] != b"\x7fELF":
            raise NotElf(f"{path}: 不是 ELF 文件")
        self.wide = self.data[4] == 2
        self.order = "<" if self.data[5] == 1 else ">"
        head = "HHIQQQIHHHHHH" if self.wide else "HHIIIIIHHHHHH"
        fields = struct.unpack_from(self.order + head, self.data, 16)
        self.machine = MACHINES.get(fields[1], f"machine-{fields[1]}")
        offset, entry, count, names = fields[5], fields[10], fields[11], fields[12]
        layout = self.order + ("IIQQQQIIQQ" if self.wide else "IIIIIIIIII")
        raw = [struct.unpack_from(layout, self.data, offset + i * entry) for i in range(count)]
        table = self.data[raw[names][4] : raw[names][4] + raw[names][5]] if count else b""
        self.sections = [
            {
                "name": _string(table, item[0]),
                "type": item[1],
                "flags": item[2],
                "offset": item[4],
                "size": item[5],
                "link": item[6],
                "entry": item[9],
            }
            for item in raw
        ]

    def body(self, section):
        return self.data[section["offset"] : section["offset"] + section["size"]]

    def find(self, name):
        return next((item for item in self.sections if item["name"] == name), None)

    def build_id(self):
        note = self.find(".note.gnu.build-id")
        if note is None:
            return None
        body = self.body(note)
        names, descs, _ = struct.unpack_from(self.order + "III", body)
        start = 12 + (names + 3) // 4 * 4
        return body[start : start + descs].hex()

    def producers(self):
        comment = self.find(".comment")
        if comment is None:
            return []
        parts = {text.decode("utf-8", "replace") for text in self.body(comment).split(b"\0") if text}
        return sorted(parts)

    def needed(self):
        dynamic = self.find(".dynamic")
        if dynamic is None or dynamic["type"] != SHT_DYNAMIC:
            return []
        strings = self.body(self.sections[dynamic["link"]])
        layout = self.order + ("QQ" if self.wide else "II")
        body = self.body(dynamic)
        width = struct.calcsize(layout)
        found = []
        for at in range(0, len(body) - width + 1, width):
            tag, value = struct.unpack_from(layout, body, at)
            if tag == 0:
                break
            if tag == 1:
                found.append(_string(strings, value))
        return found

    def symbols(self):
        """有大小的函数和数据符号：`(名字, 大小, 所在段)`，同地址的别名只算一次。"""
        table = next((item for item in self.sections if item["type"] == SHT_SYMTAB), None)
        if table is None:
            return
        strings = self.body(self.sections[table["link"]])
        layout = self.order + ("IBBHQQ" if self.wide else "IIIBBH")
        width = struct.calcsize(layout)
        body = self.body(table)
        seen = set()
        for at in range(0, len(body) - width + 1, width):
            item = struct.unpack_from(layout, body, at)
            if self.wide:
                name, info, _, index, address, size = item
            else:
                name, address, size, info, _, index = item
            if info & 15 not in (STT_OBJECT, STT_FUNC) or not size or index >= len(self.sections):
                continue
            if (index, address) in seen:
                continue
            seen.add((index, address))
            yield _string(strings, name), size, self.sections[index]


def v0_crates(symbol):
    at = 0
    while found := V0_CRATE.search(symbol, at):
        at = found.end() + int(found.group(1))
        yield symbol[found.end() : at]


def owner(symbol):
    """这段代码替哪个 crate 存在。认不出就明说，不猜。"""
    if symbol.startswith("_R"):
        crates = list(v0_crates(symbol))
        served = next((name for name in crates if name not in GENERIC_HOSTS), None)
        if served or crates:
            return served or crates[0]
    if symbol.startswith("_ZN"):
        found = LEGACY_CRATE.match(symbol)
        if found:
            return found.group(2)[: int(found.group(1))]
    for pattern, name in C_SOURCES:
        if pattern.match(symbol):
            return name
    return "其他 C / 汇编"


def gzip_size(pieces):
    """模拟按发布包用的 gzip 默认级别压缩后有多大；只在内存算大小，不生成压缩包。"""
    packer = zlib.compressobj(6, wbits=16 + zlib.MAX_WBITS)
    return sum(len(packer.compress(piece)) for piece in pieces) + len(packer.flush())


def identity(path):
    data = Path(path).read_bytes()
    return {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}


def describe(path, top=25):
    """读实际 ELF 文件；顶层的体积与身份来自磁盘，`estimates` 只是内存里的模拟估算。

    模拟估算不会生成压缩后的文件，也不会改写或裁剪原文件。
    """
    elf = Elf(path)
    data = memoryview(elf.data)
    kept = (
        data[item["offset"] : item["offset"] + item["size"]]
        for item in elf.sections
        if item["type"] != SHT_NOBITS and not SEPARABLE.match(item["name"])
    )
    groups = defaultdict(int)
    for item in elf.sections:
        if item["type"] == SHT_NOBITS or not item["name"]:
            continue
        name = item["name"]
        if SEPARABLE.match(name):
            groups["可分离的符号与调试信息"] += item["size"]
        elif name in UNWIND:
            groups["异常展开表"] += item["size"]
        elif RELOCATION.match(name):
            groups["重定位"] += item["size"]
        elif item["flags"] & SHF_EXECINSTR:
            groups["机器码"] += item["size"]
        elif item["flags"] & SHF_ALLOC:
            groups["只读数据" if name.startswith(".rodata") else "其他装载数据"] += item["size"]
        else:
            groups["其他不装载"] += item["size"]
    total = len(elf.data)
    groups["头和对齐"] = total - sum(groups.values())

    code = defaultdict(int)
    count = defaultdict(int)
    for name, size, section in elf.symbols():
        if section["flags"] & SHF_EXECINSTR:
            who = owner(name)
            code[who] += size
            count[who] += 1
    has_symbols = bool(code)
    known = sum(code.values())
    ranked = sorted(code.items(), key=lambda item: -item[1])
    return {
        "path": str(path),
        "bytes": total,
        "sha256": hashlib.sha256(data).hexdigest(),
        "build_id": elf.build_id(),
        "arch": elf.machine,
        "producers": elf.producers(),
        "needed": elf.needed(),
        "groups": dict(sorted(groups.items(), key=lambda item: -item[1])),
        "estimates": {
            "gzip_bytes": gzip_size([elf.data]),
            "without_separable_bytes": total - groups["可分离的符号与调试信息"],
            "gzip_without_separable_bytes": gzip_size(kept),
        },
        "code_by_crate": {
            "available": has_symbols,
            "unattributed": groups["机器码"] - known if has_symbols else groups["机器码"],
            "top": [
                {"crate": name, "bytes": size, "functions": count[name]} for name, size in ranked[:top]
            ],
            "rest": sum(size for _, size in ranked[top:]),
        },
    }

