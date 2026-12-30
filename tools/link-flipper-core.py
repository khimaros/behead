#!/usr/bin/env python3
"""pre-link libbehead_flipper.a into a compact relocatable object for ufbt.

replaces Rust's prebuilt panic-formatting/alloc-error handlers with a direct
abort trap and forwards ARM EABI memory intrinsics to Flipper firmware Flash
libc so core/alloc rodata strings and compiler_builtins mem routines stay out
of Flipper Zero SRAM."""

import argparse
import pathlib
import re
import subprocess
import tempfile

PANIC_SYM_RE = re.compile(
    r"panicking|unwrap_failed|expect_failed|slice_index_fail|"
    r"len_mismatch_fail|RangeError|handle_error|handle_alloc_error|"
    r"alloc_error_handler|Formatter.*pad"
)

EXPORTS = [
    "behead_fz_new",
    "behead_fz_free",
    "behead_fz_receive",
    "behead_fz_h264_config_len",
    "behead_fz_needs_splash",
    "behead_fz_send_splash_stream",
    "behead_fz_pop_tx",
    "behead_fz_snapshot",
    "behead_fz_is_shutdown",
    "behead_fz_force_keyframe",
    "behead_fz_aoa_reply",
]


def tool_path(prefix: pathlib.Path, name: str) -> str:
    cand = prefix / name
    return str(cand) if cand.is_file() else name


def find_panic_undefs(ar: str, nm: str, archive: pathlib.Path, tmp: pathlib.Path) -> list[str]:
    members = subprocess.check_output([ar, "t", str(archive)], text=True).splitlines()
    crate_objs = [m for m in members if m.startswith("behead_flipper-")]
    if not crate_objs:
        raise RuntimeError(f"no behead_flipper objects found in {archive}")
    subprocess.run([ar, "x", str(archive.resolve()), *crate_objs], cwd=tmp, check=True)
    nm_out = subprocess.check_output([nm, "-u", *[str(tmp / m) for m in crate_objs]], text=True)
    syms: list[str] = []
    for line in nm_out.splitlines():
        parts = line.split()
        if len(parts) == 2 and parts[0] == "U" and PANIC_SYM_RE.search(parts[1]):
            if parts[1] not in syms:
                syms.append(parts[1])
    return syms


def build_stubs(cc: str, panic_syms: list[str], out_obj: pathlib.Path) -> None:
    lines = [
        '.syntax unified',
        '.thumb',
        '.section .note.GNU-stack,"",%progbits',
        '.section .text.rust_panic_trap,"ax",%progbits',
        '.thumb_func',
        '__behead_rust_trap:',
        '  b abort',
    ]
    for sym in panic_syms:
        lines.append(f'.global {sym}')
        lines.append(f'.thumb_set {sym}, __behead_rust_trap')

    mem_forwards = [
        ("__behead_fw_memcpy", ["__aeabi_memcpy", "__aeabi_memcpy4", "__aeabi_memcpy8"]),
        ("__behead_fw_memmove", ["__aeabi_memmove", "__aeabi_memmove4"]),
        ("__behead_fw_memset", ["__aeabi_memset", "__aeabi_memset4"]),
        ("__behead_fw_memclr", ["__aeabi_memclr", "__aeabi_memclr4", "__aeabi_memclr8"]),
    ]
    for target, aliases in mem_forwards:
        primary = aliases[0]
        lines.append(f'.section .text.{target},"ax",%progbits')
        lines.append(f'.global {primary}')
        lines.append('.thumb_func')
        lines.append(f'{primary}:')
        lines.append(f'  b {target}')
        for alias in aliases[1:]:
            lines.append(f'.global {alias}')
            lines.append(f'.thumb_set {alias}, {primary}')

    asm = out_obj.with_suffix(".S")
    asm.write_text("\n".join(lines) + "\n", encoding="utf-8")
    subprocess.run([cc, "-mcpu=cortex-m4", "-mthumb", "-c", str(asm), "-o", str(out_obj)], check=True)


def main() -> int:
    parser = argparse.ArgumentParser(description="pre-link Flipper Rust core object")
    parser.add_argument("--toolchain-bin", type=pathlib.Path, required=True)
    parser.add_argument("--archive", type=pathlib.Path, required=True)
    parser.add_argument("--out", type=pathlib.Path, required=True)
    args = parser.parse_args()

    ar = tool_path(args.toolchain_bin, "arm-none-eabi-ar")
    cc = tool_path(args.toolchain_bin, "arm-none-eabi-gcc")
    ld = tool_path(args.toolchain_bin, "arm-none-eabi-ld")
    nm = tool_path(args.toolchain_bin, "arm-none-eabi-nm")
    objcopy = tool_path(args.toolchain_bin, "arm-none-eabi-objcopy")

    with tempfile.TemporaryDirectory() as td:
        tmp = pathlib.Path(td)
        panic_syms = find_panic_undefs(ar, nm, args.archive, tmp)
        stubs_obj = tmp / "stubs.o"
        build_stubs(cc, panic_syms, stubs_obj)

        cmd = [ld, "-r", "--gc-sections", "--allow-multiple-definition"]
        for exp in EXPORTS:
            cmd.extend(["-u", exp])
        cmd.extend(["-o", str(args.out), str(stubs_obj), str(args.archive)])
        subprocess.run(cmd, check=True)

    subprocess.run(
        [objcopy, "--remove-section=.ARM.exidx*", "--remove-section=.ARM.extab*", str(args.out)],
        check=True,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
