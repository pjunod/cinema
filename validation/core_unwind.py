"""Print the threads of an x86-64 Linux core file with nothing but Python.

    python3 validation/core_unwind.py CORE

The CI image has no debugger and its VMs cannot download one, so this reads
what a debugger would: registers and memory from the core, call frame
information (`.eh_frame`) and symbols from the program files on disk. Of the
core's contents it prints registers and code addresses only, because a core
holds the job's environment.

Every frame says how it was found: `cfi` is exact, `frame-pointer`, `stack-top`
and `scan` are guesses made where a function has no frame information, and
`cfi after a guess` is only as good as the guess above it. Each
frame keeps its module and offset, so any symbolizer can check it later.
docs/ci/TEST-CRASH-EVIDENCE.md is the guide.
"""

from __future__ import annotations

from bisect import bisect_right
from collections import deque
import mmap
import os
import shutil
import struct
import subprocess
import sys

ELF_HEADER = struct.Struct("<16sHHIQQQIHHHHHH")
PROGRAM_HEADER = struct.Struct("<IIQQQQQQ")
SECTION_HEADER = struct.Struct("<IIQQQQIIQQ")
SYMBOL = struct.Struct("<IBBHQQ")
NOTE_HEADER = struct.Struct("<III")
ET_CORE, EM_X86_64 = 4, 62
PT_LOAD, PT_NOTE, PT_GNU_EH_FRAME = 1, 4, 0x6474E550
# The signals whose siginfo carries the address at fault: SIGILL, SIGBUS, SIGFPE, SIGSEGV.
FAULTS, SI_KERNEL = (4, 7, 8, 11), 128
NT_PRSTATUS, NT_AUXV, NT_SIGINFO, NT_FILE = 1, 6, 0x53494749, 0x46494C45
AT_ENTRY, AT_SYSINFO_EHDR = 9, 33
MAX_NOTES_BYTES = 64 << 20
PAGE = 4096
WORD = (1 << 64) - 1

# struct user_regs_struct, and the DWARF number of each register that has one.
USER_REGISTERS = ("r15 r14 r13 r12 rbp rbx r11 r10 r9 r8 rax rcx rdx rsi rdi orig_rax rip cs eflags rsp ss "
                  "fs_base gs_base ds es fs gs").split()
DWARF_REGISTERS = "rax rdx rcx rbx rsi rdi rbp rsp r8 r9 r10 r11 r12 r13 r14 r15 rip".split()
RBP, RSP, RIP = 6, 7, 16
# A stack overflow is thousands of frames: show where it died and what started it.
MAX_FRAMES, FIRST_FRAMES, LAST_FRAMES = 100_000, 100, 30
SCAN_WORDS = 1024


def program_headers(data, header):
    table, size, count = header[5], header[9], header[10]
    return [PROGRAM_HEADER.unpack_from(data, table + size * index) for index in range(count)]


def notes(core):
    """(type, body) for each note of a 64-bit little-endian core open for reading, or None."""
    raw = core.read(ELF_HEADER.size)
    if len(raw) < ELF_HEADER.size:
        return None
    header = ELF_HEADER.unpack(raw)
    if header[0][:6] != b"\x7fELF\x02\x01" or header[1] != ET_CORE:
        return None
    core.seek(header[5])
    table, found = core.read(PROGRAM_HEADER.size * header[10]), []
    for row in PROGRAM_HEADER.iter_unpack(table[:len(table) // PROGRAM_HEADER.size * PROGRAM_HEADER.size]):
        if row[0] != PT_NOTE:
            continue
        core.seek(row[2])
        data, at = core.read(min(row[5], MAX_NOTES_BYTES)), 0
        while at + NOTE_HEADER.size <= len(data):
            name, length, kind = NOTE_HEADER.unpack_from(data, at)
            start = at + NOTE_HEADER.size + (name + 3 & ~3)
            found.append((kind, data[start:start + length]))
            at = start + (length + 3 & ~3)
    return found


def mapped_files(body):
    """(first address, last, offset in the file, name) of an NT_FILE note."""
    if len(body) < 16:
        return []
    count, unit = struct.unpack_from("<QQ", body)
    end = 16 + 24 * count
    if end > len(body):
        return []
    names = body[end:].split(b"\0")
    rows = [struct.unpack_from("<QQQ", body, 16 + 24 * index) for index in range(count)]
    return [(first, last, offset * unit, os.fsdecode(name)) for (first, last, offset), name in zip(rows, names)]


def auxiliary(body):
    return dict(struct.iter_unpack("<QQ", body[:len(body) // 16 * 16]))


class Reader:
    """Little-endian and LEB128 fields of `data` from `at`, where `address` is the address of data[0]."""

    def __init__(self, data, at=0, address=0):
        self.data, self.at, self.address = data, at, address

    def take(self, form):
        value = struct.unpack_from("<" + form, self.data, self.at)[0]
        self.at += struct.calcsize("<" + form)
        return value

    def bytes(self, count):
        self.at += count
        return bytes(self.data[self.at - count:self.at])

    def uleb(self, signed=False):
        value = shift = 0
        while True:
            byte = self.data[self.at]
            self.at += 1
            value |= (byte & 0x7F) << shift
            shift += 7
            if not byte & 0x80:
                return value - (1 << shift) if signed and byte & 0x40 else value

    def sleb(self):
        return self.uleb(signed=True)

    def pointer(self, encoding, data_base=0):
        """A DW_EH_PE pointer, its indirection aside."""
        if encoding == 0xFF:
            return None
        here, kind = self.address + self.at, encoding & 0x0F
        value = (self.uleb() if kind == 1 else self.sleb() if kind == 9 else
                 self.take({0: "Q", 2: "H", 3: "I", 4: "Q", 10: "h", 11: "i", 12: "q"}[kind]))
        base = {0x00: 0, 0x10: here, 0x30: data_base}[encoding & 0x70]
        return value + base & WORD


class Module:
    """One mapped program file: its frame information and symbols, by its own addresses."""

    def __init__(self, name, data):
        self.name, self.data = name, data
        header = ELF_HEADER.unpack_from(data)
        if header[0][:6] != b"\x7fELF\x02\x01" or header[2] != EM_X86_64:
            raise ValueError("not an x86-64 ELF file")
        self.header, self.segments = header, program_headers(data, header)
        self.loads = [row for row in self.segments if row[0] == PT_LOAD]
        self.bias = 0
        self._symbols = None
        self.frames = {}

    def biases(self, start, offset):
        """The load addresses that a mapping of this file at `start` from `offset` can stand for."""
        return [start - (row[3] & -PAGE) for row in self.loads if row[2] & -PAGE == offset]

    def code(self):
        return next((row[3] for row in self.loads if row[1] & 1), None)

    def file_offset(self, address):
        for _kind, _flags, offset, virtual, _physical, size, _memory, _align in self.loads:
            if virtual <= address < virtual + size:
                return address - virtual + offset
        return None

    def is_code(self, address):
        return any(row[1] & 1 and row[3] <= address < row[3] + row[5] for row in self.loads)

    def reader(self, address):
        offset = self.file_offset(address)
        return None if offset is None else Reader(self.data, offset, address - offset)

    def symbols(self):
        if self._symbols is None:
            found = {}
            table, size, count = self.header[6], self.header[11], self.header[12]
            sections = [SECTION_HEADER.unpack_from(self.data, table + size * index) for index in range(count)
                        if table + size * (index + 1) <= len(self.data)]
            for section in sections:
                if section[1] not in (2, 11) or section[6] >= len(sections):  # SHT_SYMTAB, SHT_DYNSYM
                    continue
                strings = sections[section[6]][4]
                rows = bytes(self.data[section[4]:section[4] + section[5] // SYMBOL.size * SYMBOL.size])
                for name, info, _other, index, value, length in SYMBOL.iter_unpack(rows):
                    if info & 0xF in (2, 10) and index:  # STT_FUNC, STT_GNU_IFUNC
                        found[value] = max(found.get(value, (-1, 0)), (length, strings + name))
            self._symbols = sorted((value, *rest) for value, rest in found.items())
        return self._symbols

    def symbol(self, address):
        """`name+offset` of the function that holds `address`, or None."""
        rows = self.symbols()
        index = bisect_right(rows, address, key=lambda row: row[0]) - 1
        # A label inside a function can stand between it and the address.
        held = next((row for row in reversed(rows[max(0, index - 15):index + 1])
                     if address < row[0] + max(row[1], 1)), None)
        if held is None:
            return None
        value, _length, name = held
        end = self.data.find(b"\0", name)
        return f"{os.fsdecode(bytes(self.data[name:end]))}+{address - value:#x}"

    def entry(self, address):
        """The frame description entry that covers `address`, through the sorted .eh_frame_hdr table."""
        row = next((row for row in self.segments if row[0] == PT_GNU_EH_FRAME), None)
        if row is None:
            return None
        head = self.reader(row[3])
        version, frame, counted, table = (head.take("B") for _ in range(4))
        if version != 1 or table != 0x3B:  # sorted pairs of signed 32-bit offsets from the header
            return None
        head.pointer(frame, row[3])
        low, high, base = 0, head.pointer(counted, row[3]), head.at
        while low < high:
            middle = (low + high) // 2
            if row[3] + struct.unpack_from("<i", self.data, base + 8 * middle)[0] <= address:
                low = middle + 1
            else:
                high = middle
        if not low:
            return None
        return FrameEntry(self, row[3] + struct.unpack_from("<i", self.data, base + 8 * (low - 1) + 4)[0])

    def row(self, address):
        """(cfa rule, {register: rule}, return register, signal frame) at `address`, or None."""
        if address not in self.frames:
            entry = self.entry(address)
            self.frames[address] = entry.row(address) if entry and entry.first <= address < entry.last else None
        return self.frames[address]


class FrameEntry:
    def __init__(self, module, address):
        reader = module.reader(address)
        self.length(reader)
        here = reader.address + reader.at
        cie = module.reader(here - reader.take("I"))
        self.common(cie)
        self.first = reader.pointer(self.encoding)
        self.last = self.first + reader.pointer(self.encoding & 0x0F)
        if self.sized:
            reader.at += reader.uleb()
        self.program = (reader, reader.at, self.end)

    def length(self, reader):
        size = reader.take("I")
        if size == 0xFFFFFFFF:
            size = reader.take("Q")
        self.end = reader.at + size

    def common(self, reader):
        end = self.end
        self.length(reader)
        cie_end, self.end = self.end, end
        reader.take("I")
        version = reader.take("B")
        augmentation = b""
        while (byte := reader.take("B")):
            augmentation += bytes([byte])
        self.code, self.data = reader.uleb(), reader.sleb()
        self.returns = reader.take("B") if version == 1 else reader.uleb()
        self.encoding, self.sized, self.signal = 0, augmentation[:1] == b"z", b"S" in augmentation
        if self.sized:
            size = reader.uleb()
            start = reader.at
            for letter in augmentation[1:].decode():
                if letter == "R":
                    self.encoding = reader.take("B")
                elif letter == "L":
                    reader.take("B")
                elif letter == "P":
                    reader.pointer(reader.take("B"))
            reader.at = start + size
        elif augmentation:
            raise ValueError(f"unknown frame augmentation {augmentation!r}")
        self.initial = (reader, reader.at, cie_end)

    def row(self, address):
        state = {"cfa": None, "rules": {}}
        self.run(self.initial, state, {}, address, None)
        defaults = dict(state["rules"])
        self.run(self.program, state, defaults, address, self.first)
        return state["cfa"], state["rules"], self.returns, self.signal

    def run(self, program, state, defaults, address, location):
        """Execute call frame instructions until the row that holds `address`."""
        reader, reader.at, end = program
        rules, stack = state["rules"], []

        def restore(register):
            if register in defaults:
                rules[register] = defaults[register]
            else:
                rules.pop(register, None)

        while reader.at < end:
            code = reader.take("B")
            high, low = code & 0xC0, code & 0x3F
            step = None
            if high == 0x40:
                step = low
            elif high == 0x80:
                rules[low] = ("offset", reader.uleb() * self.data)
            elif high == 0xC0:
                restore(low)
            elif code == 0x01:
                location = reader.pointer(self.encoding)
                if location > address:
                    return
            elif code in (0x02, 0x03, 0x04):
                step = reader.take({2: "B", 3: "H", 4: "I"}[code])
            elif code == 0x05:
                register = reader.uleb()
                rules[register] = ("offset", reader.uleb() * self.data)
            elif code == 0x06:
                restore(reader.uleb())
            elif code == 0x07:
                rules[reader.uleb()] = ("undefined", None)
            elif code == 0x08:
                rules.pop(reader.uleb(), None)
            elif code == 0x09:
                register = reader.uleb()
                rules[register] = ("register", reader.uleb())
            elif code == 0x0A:
                stack.append((state["cfa"], dict(rules)))
            elif code == 0x0B:
                state["cfa"], saved = stack.pop()
                rules.clear()
                rules.update(saved)
            elif code == 0x0C:
                state["cfa"] = (reader.uleb(), reader.uleb())
            elif code == 0x0D:
                state["cfa"] = (reader.uleb(), state["cfa"][1])
            elif code == 0x0E:
                state["cfa"] = (state["cfa"][0], reader.uleb())
            elif code == 0x0F:
                state["cfa"] = reader.bytes(reader.uleb())
            elif code in (0x10, 0x16):
                register = reader.uleb()
                rules[register] = ("expression" if code == 0x10 else "value", reader.bytes(reader.uleb()))
            elif code == 0x11:
                register = reader.uleb()
                rules[register] = ("offset", reader.sleb() * self.data)
            elif code == 0x12:
                state["cfa"] = (reader.uleb(), reader.sleb() * self.data)
            elif code == 0x13:
                state["cfa"] = (state["cfa"][0], reader.sleb() * self.data)
            elif code in (0x14, 0x15):
                register = reader.uleb()
                rules[register] = ("value-offset", (reader.uleb() if code == 0x14 else reader.sleb()) * self.data)
            elif code == 0x2E:
                reader.uleb()
            elif code:
                raise ValueError(f"unknown call frame instruction {code:#x}")
            if step is not None:
                location += step * self.code
                if location > address:
                    return


def evaluate(expression, registers, memory, initial=()):
    """The DWARF expressions that compilers and the linker put in frame information."""
    reader, stack = Reader(expression), list(initial)
    signed = lambda value: value - (1 << 64) if value >> 63 else value  # noqa: E731
    binary = {0x1A: lambda a, b: a & b, 0x1C: lambda a, b: a - b, 0x1E: lambda a, b: a * b, 0x21: lambda a, b: a | b,
              0x22: lambda a, b: a + b, 0x24: lambda a, b: a << min(b, 64), 0x25: lambda a, b: a >> min(b, 64),
              0x27: lambda a, b: a ^ b,
              0x29: lambda a, b: a == b, 0x2A: lambda a, b: signed(a) >= signed(b),
              0x2B: lambda a, b: signed(a) > signed(b), 0x2C: lambda a, b: signed(a) <= signed(b),
              0x2D: lambda a, b: signed(a) < signed(b), 0x2E: lambda a, b: a != b}
    constants = {0x08: "B", 0x09: "b", 0x0A: "H", 0x0B: "h", 0x0C: "I", 0x0D: "i", 0x0E: "Q", 0x0F: "q"}
    while reader.at < len(expression):
        code = reader.take("B")
        if code == 0x06:
            stack.append(memory(stack.pop()))
        elif code in constants:
            stack.append(reader.take(constants[code]) & WORD)
        elif code in (0x10, 0x11):
            stack.append((reader.uleb() if code == 0x10 else reader.sleb()) & WORD)
        elif code == 0x12:
            stack.append(stack[-1])
        elif code == 0x13:
            stack.pop()
        elif code == 0x14:
            stack.append(stack[-2])
        elif code == 0x16:
            stack[-1], stack[-2] = stack[-2], stack[-1]
        elif code in binary:
            right, left = stack.pop(), stack.pop()
            stack.append(int(binary[code](left, right)) & WORD)
        elif code == 0x23:
            stack.append(stack.pop() + reader.uleb() & WORD)
        elif 0x30 <= code <= 0x4F:
            stack.append(code - 0x30)
        elif 0x70 <= code <= 0x8F:
            stack.append(registers[code - 0x70] + reader.sleb() & WORD)
        else:
            raise ValueError(f"unknown expression operation {code:#x}")
    return stack[-1]


class Core:
    def __init__(self, path):
        with open(path, "rb") as core:
            found = notes(core)
            if found is None:
                raise ValueError("not a 64-bit core file")
            self.data = mmap.mmap(core.fileno(), 0, access=mmap.ACCESS_READ)
        header = ELF_HEADER.unpack_from(self.data)
        if header[2] != EM_X86_64:
            raise ValueError("not an x86-64 core file")
        headers = [row for row in program_headers(self.data, header) if row[0] == PT_LOAD]
        self.code = [(row[3], row[3] + row[6]) for row in headers if row[1] & 1]
        self.truncated = any(row[2] + row[5] > len(self.data) for row in headers)
        self.loads = sorted((row[3], row[5], row[2]) for row in headers if row[5])
        self.threads, self.fault, self.modules, self.missing = [], None, [], []
        files, extra = [], {}
        for kind, body in found:
            if kind == NT_PRSTATUS:  # the thread that died comes first
                registers = dict(zip(USER_REGISTERS, struct.unpack_from("<27Q", body, 112)))
                self.threads.append((struct.unpack_from("<i", body, 32)[0], registers))
            elif kind == NT_SIGINFO and self.fault is None:
                number, _error, code = struct.unpack_from("<iii", body)
                self.fault = (number, code, struct.unpack_from("<Q", body, 16)[0])
            elif kind == NT_FILE:
                files = mapped_files(body)
            elif kind == NT_AUXV:
                extra = auxiliary(body)
        self.files = files
        self.load_modules(extra.get(AT_SYSINFO_EHDR))

    def load_modules(self, vdso):
        mapped = {}
        for start, _last, offset, name in self.files:
            mapped.setdefault(name, []).append((start, offset))
        for name, places in mapped.items():
            try:
                with open(name, "rb") as file:
                    data = mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ)
                if data[:4] != b"\x7fELF":
                    continue
                module = Module(name, data)
                if module.code() is None:
                    continue
                # A file can also be mapped as plain data, as Rust's backtrace
                # printer maps every library: the load address is the one that
                # puts the file's code where the program had code.
                bias = next((bias for start, offset in places for bias in module.biases(start, offset)
                             if self.runs(bias + module.code())), None)
                if bias is None:
                    raise ValueError("mapped, but not as a program")
                module.bias = bias
                page = self.read(next(start for start, offset in places if bias in module.biases(start, offset)), PAGE)
                if page.startswith(b"\x7fELF") and data[:len(page)] != page:
                    raise ValueError("the file changed since the crash")
                self.modules.append(module)
            except (OSError, ValueError, struct.error) as error:
                self.missing.append(f"{name}: {error}")
        if vdso:
            image = next((bytes(self.data[offset:offset + size]) for start, size, offset in self.loads
                          if start == vdso), None)
            if image:
                module = Module("[vdso]", image)
                module.bias = module.biases(vdso, 0)[0]
                self.modules.append(module)

    def runs(self, address):
        return any(first <= address < last for first, last in self.code)

    def read(self, address, count):
        """Up to `count` bytes that the core holds at `address`."""
        index = bisect_right(self.loads, address, key=lambda row: row[0]) - 1
        if index < 0:
            return b""
        start, size, offset = self.loads[index]
        within = address - start
        return bytes(self.data[offset + within:offset + min(size, within + count)]) if within < size else b""

    def word(self, address):
        data = self.read(address, 8)
        if len(data) < 8:
            raise ValueError(f"no memory at {address:#x}")
        return struct.unpack("<Q", data)[0]

    def module(self, address):
        for module in self.modules:
            if module.is_code(address - module.bias):
                return module
        return None

    def step(self, registers, exact, guessed=False):
        """(caller's registers, how they were found, whether this is a signal frame), or None at the end."""
        pc = registers[RIP]
        address = pc if exact else pc - 1
        module = self.module(address)
        if module:
            try:
                row = module.row(address - module.bias)
                if row and row[0] is not None:
                    found = self.apply(row, registers)
                    # Below a guess, a row can be the wrong one: believe it only if it leads to code.
                    if not guessed or found is None or self.module(found[0][RIP] - 1):
                        return found
            except (ValueError, struct.error, IndexError, KeyError, TypeError):
                pass
        return self.guess(registers, jumped=exact and module is None)

    def apply(self, row, registers):
        cfa, rules, returns, signal = row
        cfa = (evaluate(cfa, registers, self.word) if isinstance(cfa, bytes) else registers[cfa[0]] + cfa[1]) & WORD
        caller = list(registers)
        for register, (kind, value) in rules.items():
            if register >= len(caller):
                continue
            if kind == "offset":
                caller[register] = self.word(cfa + value & WORD)
            elif kind == "value-offset":
                caller[register] = cfa + value & WORD
            elif kind == "register":
                caller[register] = registers[value]
            elif kind == "expression":
                caller[register] = self.word(evaluate(value, registers, self.word, [cfa]))
            elif kind == "value":
                caller[register] = evaluate(value, registers, self.word, [cfa])
        if rules.get(returns, ("undefined",))[0] == "undefined":
            return None  # the outermost frame says so
        caller[RIP] = caller[returns]
        if RSP not in rules:
            caller[RSP] = cfa
        if not signal and caller[RSP] <= registers[RSP]:
            raise ValueError("the stack does not unwind")
        return caller, "cfi", signal

    def guess(self, registers, jumped):
        stack = registers[RSP]
        top = self.read(stack, 8 * SCAN_WORDS)
        words = [value for value, in struct.iter_unpack("<Q", top[:len(top) // 8 * 8])]
        caller = list(registers)
        if jumped and words and self.module(words[0] - 1):
            caller[RIP], caller[RSP] = words[0], stack + 8  # a call to an address that is not code
            return caller, "stack-top", False
        base = registers[RBP]
        saved = self.read(base, 16)
        if stack <= base < stack + (1 << 20) and len(saved) == 16:
            above, target = struct.unpack("<QQ", saved)
            if self.module(target - 1):
                caller[RBP], caller[RIP], caller[RSP] = above, target, base + 16
                return caller, "frame-pointer", False
        for index, value in enumerate(words):
            if value and self.module(value - 1):
                caller[RIP], caller[RSP] = value, stack + 8 * (index + 1)
                return caller, "scan", False
        return None

    def frames(self, registers, limit=MAX_FRAMES):
        """(address, stack pointer, how the frame was found, whether the address is exact) of each frame.

        Then a last row, whose address is None and whose third field says why the thread ends there.
        """
        current = [registers[name] for name in DWARF_REGISTERS]
        how, exact, guessed = "registers", True, False
        for _ in range(limit):
            yield current[RIP], current[RSP], how, exact
            found = self.step(current, exact, guessed)
            if found is None or not found[0][RIP]:
                module = self.module(current[RIP] if exact else current[RIP] - 1)
                complete = module and not guessed and self.read(current[RSP], 8)
                yield None, None, "the outermost frame" if complete else "no caller found: this is not the whole stack", True
                return
            current, how, exact = found
            if how != "cfi":
                guessed = True
            elif guessed:
                how = "cfi after a guess"
        yield None, None, f"stopped at {limit} frames: this is not the whole stack", True

    def line(self, number, frame):
        address, stack, how, exact = frame
        if address is None:
            return f"  end: {how}"
        if how != "registers" and address >= PAGE and not any(row[0] <= address < row[1] for row in self.files) \
                and self.module(address - 1) is None:
            return f"  #{number:<3} an address outside every program file  [{how}, sp {stack:#x}]"  # it may be data
        return f"  #{number:<3} {address:#018x} {self.describe(address, exact)}  [{how}, sp {stack:#x}]"

    def describe(self, address, exact):
        module = self.module(address if exact else address - 1)
        if module is None:
            name = next((row[3] for row in self.files if row[0] <= address < row[1]), None)
            return f"?? {name or '(not in a mapped file)'}"
        inside = address - module.bias
        name = module.symbol(inside if exact else inside - 1)
        if name and not exact:
            name, offset = name.rsplit("+", 1)
            name = f"{name}+{int(offset, 16) + 1:#x}"
        return f"{name or '??'} ({os.path.basename(module.name)}+{inside:#x})"


def report(path):
    """The report in parts, so that a reader stopped at its time limit has shown the threads it finished."""
    core = Core(path)
    lines = []
    if core.fault:
        number, code, address = core.fault
        # Any other signal's siginfo has the sender's process there.
        where = f", fault address {address:#x}" if number in FAULTS and 0 < code < SI_KERNEL else ""
        lines.append(f"signal {number}, code {code}{where}")
    if core.truncated:
        lines.append("the core file is cut short: memory is missing")
    lines += [f"no symbols: {reason}" for reason in core.missing]
    for index, (thread, registers) in enumerate(core.threads):
        yield demangle("\n".join(lines) + "\n")
        lines = ["", f"thread {thread}" + (" (the one that died)" if index == 0 else "")]
        if index == 0:
            for start in range(0, len(USER_REGISTERS), 4):
                lines.append("  " + "  ".join(f"{name:>8} {registers[name]:#018x}"
                                              for name in USER_REGISTERS[start:start + 4]))
        try:
            last = deque(maxlen=LAST_FRAMES)
            for number, frame in enumerate(core.frames(registers)):
                if number < FIRST_FRAMES:
                    lines.append(core.line(number, frame))
                else:
                    last.append((number, frame))
            if last and last[0][0] > FIRST_FRAMES:
                lines.append(f"  ... {last[0][0] - FIRST_FRAMES} frames")
            lines += [core.line(*each) for each in last]
        except Exception as error:  # noqa: BLE001 - one unreadable thread must not hide the others
            lines.append(f"  could not unwind further: {type(error).__name__}: {error}")
    yield demangle("\n".join(lines) + "\n")


def demangle(text):
    tool = shutil.which("llvm-cxxfilt") or shutil.which("c++filt")
    if tool is None:
        return text
    try:
        done = subprocess.run([tool], input=text, capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.SubprocessError):
        return text
    return done.stdout if done.returncode == 0 and done.stdout else text


if __name__ == "__main__":
    for part in report(sys.argv[1]):
        print(part, end="", flush=True)
