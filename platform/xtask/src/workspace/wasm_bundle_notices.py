# SPDX-License-Identifier: GPL-3.0-only
"""Check bundle notices against the locked Cargo sources, not the producer's inventory."""
import hashlib
from pathlib import Path
import re
import stat


_HEADER = b"SCO opt-in Wasm host: locked Cargo build dependency notices\n\n"
_GROUP = b"\n=== SHA-256 "
_GROUP_HEADER = re.compile(br"\n=== SHA-256 ([0-9a-f]{64}) ===\n")
_DIGEST = re.compile(r"[0-9a-f]{64}")
_ROOT_NOTICE = re.compile(r"LICENSE|LICENCE|COPYING|COPYRIGHT|NOTICE", re.ASCII | re.IGNORECASE)
_LOCAL = "SCO workspace"
_CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
_EMPTY = hashlib.sha256(b"").hexdigest()

# These locked crates omit the shared licence from their published tarballs.
# A repository URL alone does not authorize replacing a crate's own notices.
_SHARED_WASMTIME = "51.0.1"
_SHARED_CRATES = {
    "cranelift-assembler-x64": "0.138.1",
    "cranelift-assembler-x64-meta": "0.138.1",
    "cranelift-bitset": "0.138.1",
    "cranelift-isle": "0.138.1",
    "cranelift-srcgen": "0.138.1",
    "pulley-interpreter": _SHARED_WASMTIME,
    "pulley-macros": _SHARED_WASMTIME,
    "wasmtime-internal-component-macro": _SHARED_WASMTIME,
    "wasmtime-internal-component-util": _SHARED_WASMTIME,
    "wasmtime-internal-core": _SHARED_WASMTIME,
    "wasmtime-internal-jit-icache-coherence": _SHARED_WASMTIME,
    "wasmtime-internal-versioned-export-macros": _SHARED_WASMTIME,
    "wasmtime-internal-wit-bindgen": _SHARED_WASMTIME,
}


class _MissingNoticeFiles(ValueError):
    def __init__(self, crate, filenames):
        self.crate = crate
        self.filenames = filenames
        super().__init__(f"{crate}: missing notice files {sorted(filenames)}")


def _expected_files(crate, package, workspace, wasmtime):
    name, version, source = crate
    directory = Path(package["manifest_path"]).parent
    expression = package["license"]
    if source == _LOCAL:
        if expression != "GPL-3.0-only" or not directory.resolve().is_relative_to(workspace):
            raise ValueError(f"{crate}: unexpected local package or licence")
        return {"SCO/LICENSE": workspace / "LICENSE"}

    files = {}
    explicit = package.get("license_file")
    if explicit is not None:
        path = directory / explicit
        try:
            filename = path.relative_to(directory).as_posix().replace("\\", "/")
        except ValueError as error:
            raise ValueError(f"{crate}: explicit licence file is outside its crate directory") from error
        files[filename] = path
    try:
        for path in directory.iterdir():
            if _ROOT_NOTICE.match(path.name) and stat.S_ISREG(path.lstat().st_mode):
                files[path.name] = path
    except OSError as error:
        raise ValueError(f"{crate}: cannot enumerate upstream notice files: {error}") from error
    if files:
        return files
    if (wasmtime == _SHARED_WASMTIME and source == _CRATES_IO
            and _SHARED_CRATES.get(name) == version and expression == "Apache-2.0 WITH LLVM-exception"):
        return {"Wasmtime upstream workspace LICENSE":
                workspace / "platform" / "notices" / f"wasmtime-{wasmtime}-LICENSE.txt"}
    raise ValueError(f"{crate}: no upstream notice files and no approved shared licence")


def _inventory(notices, end):
    if not notices.startswith(_HEADER) or end <= len(_HEADER) or notices[end - 1] != 10:
        raise ValueError("invalid notice inventory header")
    try:
        lines = notices[len(_HEADER):end - 1].decode("utf-8").split("\n")
    except UnicodeDecodeError as error:
        raise ValueError("notice inventory is not UTF-8") from error
    crates = {}
    files = None
    for line_no, line in enumerate(lines, 3):
        if line.startswith("  "):
            filename, delimiter, digest = line[2:].rpartition(": SHA-256 ")
            if files is None or not delimiter or not filename.strip() or not _DIGEST.fullmatch(digest):
                raise ValueError(f"invalid notice mapping on line {line_no}")
            if filename in files:
                raise ValueError(f"{crate}: duplicate notice mapping for {filename!r}")
            files[filename] = digest
        else:
            fields = line.split(" | ")
            coordinate = fields[0].split(" ")
            if len(fields) != 3 or len(coordinate) != 2 or not all(fields) or not all(coordinate):
                raise ValueError(f"invalid crate row on line {line_no}")
            crate = (*coordinate, fields[1])
            if crate in crates:
                raise ValueError(f"{crate}: duplicate notice crate row")
            files = {}
            crates[crate] = fields[2], files
    return crates


def _verify_texts(notices, start):
    texts = set()
    view = memoryview(notices)
    while start != -1:
        header = _GROUP_HEADER.match(notices, start)
        if header is None:
            raise ValueError(f"invalid notice text group header at byte {start}")
        digest = header[1].decode("ascii")
        start = notices.find(_GROUP, header.end())
        end = len(notices) if start == -1 else start
        if end <= header.end() + 1 or notices[end - 1] != 10:
            raise ValueError(f"notice text {digest} is empty or lacks a final separator")
        if digest in texts:
            raise ValueError(f"duplicate notice text group {digest}")
        if hashlib.sha256(view[header.end():end - 1]).hexdigest() != digest:
            raise ValueError(f"incorrect SHA-256 for notice text group {digest}")
        texts.add(digest)
    return texts


def check_notice_bytes(notices: bytes, selected, metadata, workspace: Path, wasmtime: str) -> tuple[int, int]:
    """Return verified crate and distinct text counts; metadata is Cargo's packages list."""
    start = notices.find(_GROUP)
    if start == -1:
        raise ValueError("notice inventory has no text groups")
    crates = _inventory(notices, start)
    if crates.keys() != selected:
        raise ValueError(f"wrong notice crates: missing {sorted(selected - crates.keys())}; "
                         f"unexpected {sorted(crates.keys() - selected)}")

    packages = {}
    for package in metadata:
        crate = (package["name"], package["version"], package["source"] or _LOCAL)
        if crate in selected:
            if crate in packages:
                raise ValueError(f"{crate}: duplicate Cargo metadata package")
            packages[crate] = package
    if missing := selected - packages.keys():
        raise ValueError(f"Cargo metadata is missing selected packages: {sorted(missing)}")

    workspace = workspace.resolve()
    digests = {}
    references = set()
    for crate, (expression, files) in crates.items():
        package = packages[crate]
        if not expression.strip() or expression != package["license"]:
            raise ValueError(f"{crate}: notice licence {expression!r} differs from Cargo's {package['license']!r}")
        expected = _expected_files(crate, package, workspace, wasmtime)
        if missing := expected.keys() - files.keys():
            raise _MissingNoticeFiles(crate, missing)
        if extra := files.keys() - expected.keys():
            raise ValueError(f"{crate}: unexpected notice files {sorted(extra)}")
        for filename, path in expected.items():
            if path not in digests:
                try:
                    with path.open("rb") as stream:
                        digests[path] = hashlib.file_digest(stream, "sha256").hexdigest()
                except OSError as error:
                    raise ValueError(f"{crate}: cannot read upstream notice {filename!r}: {error}") from error
            digest = digests[path]
            if digest == _EMPTY or files[filename] != digest:
                raise ValueError(f"{crate}: empty or incorrect upstream notice SHA-256 for {filename!r}")
            references.add(digest)

    texts = _verify_texts(notices, start)
    if texts != references:
        raise ValueError(f"wrong notice text groups: missing {sorted(references - texts)}; "
                         f"unreferenced {sorted(texts - references)}")
    return len(crates), len(texts)


def check_missing_unicode_notice(notices, selected, metadata, workspace, wasmtime) -> None:
    """Remove only unicode-ident's Unicode licence mapping and demand its exact refusal."""
    matches = [crate for crate in selected if crate[0] == "unicode-ident"]
    if len(matches) != 1:
        raise ValueError(f"Unicode notice control needs exactly one unicode-ident crate: {matches}")
    crate = matches[0]
    row = f"\n{crate[0]} {crate[1]} | {crate[2]} | ".encode("utf-8")
    header_end = notices.find(_GROUP)
    crate_start = notices.find(row, 0, header_end)
    if header_end == -1 or crate_start == -1:
        raise ValueError("Unicode notice control could not find the unicode-ident row")
    start = notices.index(b"\n", crate_start + len(row), header_end) + 1
    while notices.startswith(b"  ", start):
        end = notices.index(b"\n", start, header_end) + 1
        if notices.startswith(b"  LICENSE-UNICODE: SHA-256 ", start):
            break
        start = end
    else:
        raise ValueError("Unicode notice control could not find the LICENSE-UNICODE mapping")

    try:
        check_notice_bytes(notices[:start] + notices[end:], selected, metadata, workspace, wasmtime)
    except _MissingNoticeFiles as error:
        if error.crate == crate and error.filenames == {"LICENSE-UNICODE"}:
            return
        raise AssertionError(f"Unicode notice control refused the wrong files: {error}") from error
    raise AssertionError("unicode-ident notice inventory accepted a missing LICENSE-UNICODE mapping")
