"""Regenerate the portable filename collation tables using the Windows SDK's ICU data.

This is a maintainer tool. Neither building nor running the Rust scanner loads ICU.
The table stores Unicode collation elements, locale tailorings and canonical decompositions.
"""
import ctypes as c
import unicodedata as ud
from pathlib import Path


icu = c.CDLL("icu.dll")
ptr, integer, byte = c.c_void_p, c.c_int32, c.c_uint8
int_ref = c.POINTER(integer)


def api(name, result, *args):
    f = getattr(icu, name)
    f.restype, f.argtypes = result, args
    return f


open_collator = api("ucol_open", ptr, c.c_char_p, int_ref)
close_collator = api("ucol_close", None, ptr)
actual_locale = api("ucol_getLocaleByType", c.c_char_p, ptr, integer, int_ref)
locale_at = api("ucol_getAvailable", c.c_char_p, integer)
locale_count = api("ucol_countAvailable", integer)
new_iter = api("ucol_openElements", ptr, ptr, ptr, integer, int_ref)
close_iter = api("ucol_closeElements", None, ptr)
set_text = api("ucol_setText", None, ptr, ptr, integer, int_ref)
next_ce = api("ucol_next", integer, ptr, int_ref)
sort_key = api("ucol_getSortKey", integer, ptr, ptr, integer, ptr, integer)
reorders = api("ucol_getReorderCodes", integer, ptr, ptr, integer, int_ref)
attribute = api("ucol_getAttribute", integer, ptr, integer, int_ref)
variable_top = api("ucol_getVariableTop", c.c_uint32, ptr, int_ref)
tailored_set = api("ucol_getTailoredSet", ptr, ptr, int_ref)
contractions = api("ucol_getContractionsAndExpansions", None, ptr, ptr, ptr, byte, int_ref)
empty_set = api("uset_openEmpty", ptr)
set_count = api("uset_getItemCount", integer, ptr)
set_item = api("uset_getItem", integer, ptr, integer, int_ref, int_ref, ptr, integer, int_ref)
close_set = api("uset_close", None, ptr)


def elements(it, text):
    raw = text.encode("utf-16-le")
    err = integer()
    set_text(it, raw, len(raw) // 2, c.byref(err))
    out = []
    while (ce := next_ce(it, c.byref(err))) != -1:
        out.append(ce & 0xffffffff)
    assert err.value <= 0
    return tuple(out)


def take_set(handle):
    chars, strings = set(), set()
    buf = c.create_string_buffer(512)
    lo, hi, err = integer(), integer(), integer()
    for i in range(set_count(handle)):
        n = set_item(handle, i, c.byref(lo), c.byref(hi), buf, 256, c.byref(err))
        assert 0 <= n < 256 and err.value <= 0
        if n:
            strings.add(ud.normalize("NFD", buf.raw[:2*n].decode("utf-16-le")))
        else:
            chars.update(range(lo.value, hi.value+1))
    close_set(handle)
    return chars, strings


def var(n):
    assert n >= 0
    out = bytearray()
    while n >= 128:
        out.append((n & 127) | 128)
        n >>= 7
    out.append(n)
    return out


def zig(n):
    return var(2*n if n >= 0 else -2*n-1)


def sequence(seq):
    return var(len(seq)) + b"".join(var(x) for x in seq)


def blob(b):
    return var(len(b)) + b


def ranges(table):
    """Adjacent codepoints often differ by a constant weight or implicit-weight stride."""
    items = sorted(table.items())
    groups = bytearray()
    previous, end, count, i = (), -1, 0, 0
    while i < len(items):
        cp, first = items[i]
        j = i+1
        step = ()
        if j < len(items) and items[j][0] == cp+1 and len(items[j][1]) == len(first):
            step = tuple(b-a for a, b in zip(first, items[j][1]))
            j += 1
            while j < len(items) and items[j][0] == cp+j-i and len(items[j][1]) == len(first):
                if any(b-a != d for a, b, d in zip(items[j-1][1], items[j][1], step)):
                    break
                j += 1
        groups += var(cp-end-1) + var(j-i) + var(len(first))
        for k, weight in enumerate(first):
            groups += zig(weight - (previous[k] if k < len(previous) else 0))
        for delta in step:
            groups += zig(delta)
        previous, end = items[j-1][1], items[j-1][0]
        i, count = j, count+1
    return var(count) + groups


def main():
    chars = [cp for cp in range(0x110000) if ud.category(chr(cp)) not in ("Cn", "Cs", "Co")]
    # CPs added after the generating Python's Unicode version can still have ICU weights.
    char_type = api("u_charType", c.c_int8, c.c_int32)
    chars = sorted(set(chars) | {cp for cp in range(0x110000) if char_type(cp) not in (0,17,18)})
    decomposition = {cp: tuple(map(ord, ud.normalize("NFD", chr(cp)))) for cp in chars
                     if not 0xac00 <= cp <= 0xd7a3 and ud.normalize("NFD", chr(cp)) != chr(cp)}
    combining = {cp: (ud.combining(chr(cp)),) for cp in chars if ud.combining(chr(cp))}
    base, base_strings, representatives = {}, {}, {}
    seen, aliases, layers = {}, {}, []
    for tag in [b"root"] + [locale_at(i) for i in range(locale_count())]:
        err = integer()
        coll = open_collator(tag, c.byref(err))
        actual = actual_locale(coll, 0, c.byref(err))
        if actual in seen:
            aliases[tag] = seen[actual]
            close_collator(coll)
            continue
        it = new_iter(coll, None, 0, c.byref(err))
        assert err.value <= 0
        tailored, strings = take_set(tailored_set(coll, c.byref(err)))
        selected = chars if not layers or actual.startswith((b"zh", b"ja", b"ko")) else sorted(tailored)
        cset = empty_set()
        contractions(coll, cset, None, 1, c.byref(err))
        strings.update(take_set(cset)[1])
        # The root also has precomposed characters whose NFD spelling is a contraction.
        strings.update("".join(map(chr, decomposition[cp])) for cp in selected if cp in decomposition)
        records, prefixes = {}, {}
        for cp in selected:
            ce = elements(it, chr(cp))
            if not layers or ce != base.get(cp):
                records[cp] = ce
            if ce and ce[0] >> 16:
                prefixes.setdefault(ce[0] >> 16, chr(cp))
        overrides = {}
        for s in strings | base_strings.keys():
            if len(s) < 2:
                continue
            ce = elements(it, s)
            default = base_strings.get(s)
            if default is None:
                default = sum((records.get(ord(ch), base.get(ord(ch), ())) for ch in s), ())
            if ce != default:
                overrides[s] = ce
        adjust = []
        if reorders(coll, None, 0, c.byref(integer())):
            # ICU script reordering changes only the primary lead byte.
            buf = c.create_string_buffer(512)
            samples = {**representatives, **prefixes}
            offsets = {}
            for s in samples.values():
                ce = elements(it, s)
                if not ce or not ce[0] >> 16:
                    continue
                raw = s.encode("utf-16-le")
                sort_key(coll, raw, len(raw)//2, buf, 512)
                offsets[ce[0] >> 16] = buf.raw[0] - (ce[0] >> 24)
            old = 0
            for prefix, offset in sorted(offsets.items()):
                if offset != old:
                    adjust.append((prefix, offset))
                    old = offset
            adjust.append((0xfe00, 0))
        data = ranges(records) + var(len(overrides))
        for s, weights in sorted(overrides.items()):
            data += blob(s.encode()) + sequence(weights)
        data += var(len(adjust))
        for prefix, delta in sorted(adjust):
            data += var(prefix) + zig(delta)
        data += bytes([attribute(coll, 0, c.byref(err)) == 17, attribute(coll, 2, c.byref(err)) == 25])
        data += var(variable_top(coll, c.byref(err)) if attribute(coll, 1, c.byref(err)) == 20 else 0)
        if not layers:
            base, base_strings, representatives = records, overrides, prefixes
        seen[actual] = aliases[tag] = len(layers)
        layers.append(data)
        close_iter(it)
        close_collator(coll)
    output = ranges(decomposition) + ranges(combining) + var(len(aliases))
    for tag, idx in sorted(aliases.items()):
        output += blob(tag.decode().replace("_","-").lower().encode()) + var(idx)
    output += var(len(layers))
    for layer in layers:
        output += blob(layer)
    Path(__file__).with_name("weights.bin").write_bytes(output)
    print(f"{len(output)} bytes, {len(layers)} collation layers, {len(aliases)} locale names")


if __name__ == "__main__":
    main()
