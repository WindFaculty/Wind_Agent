#!/usr/bin/env python3
"""Thay usr/sbin/nvx-init + usr/sbin/nvx-managed-agent (hoặc sbin/...) trong
cpio.gz (newc), giữ nguyên mọi trường header khác, căn lề 4 byte.

Bản sản phẩm của script PoC poc/p7/repack_cpio.py: tham số hoá đường dẫn để
đóng gói biến thể runtime có guest/initramfs-root.cpio.gz (bản vá
root-workload, xem README.md cùng thư mục).

Quy trình:
  1. Đọc guest/initramfs.cpio.gz của gói đã ghim.
  2. Thay hai binary guest bằng bản build musl từ nguồn nvx đã vá.
  3. Ghi guest/initramfs-root.cpio.gz (không đụng bản gốc) và thêm/cập nhật
     dòng digest của nó trong SHA256SUMS.
"""
import argparse
import gzip
import hashlib
import pathlib
import sys

FIELDS = 13


def pad4(n: int) -> int:
    return (4 - n % 4) % 4


def repack(src: pathlib.Path, dst: pathlib.Path, replacements: dict[str, bytes]) -> None:
    raw = gzip.open(src, "rb").read()
    out = bytearray()
    off = 0
    replaced = set()
    while True:
        header = raw[off:off + 110]
        assert header[:6] == b"070701", f"bad cpio magic at {off}"
        vals = [int(header[6 + i * 8:14 + i * 8], 16) for i in range(FIELDS)]
        namesize, filesize = vals[11], vals[6]
        name = raw[off + 110:off + 110 + namesize - 1].decode()
        data_start = off + 110 + namesize + pad4(110 + namesize)
        data = raw[data_start:data_start + filesize]
        base = name.rsplit("/", 1)[-1]
        if base in replacements and filesize > 0:
            assert base not in replaced, f"{base} xuất hiện 2 lần trong {src.name}"
            data = replacements[base]
            vals[6] = len(data)
            replaced.add(base)
        new_header = b"070701" + b"".join(f"{v:08x}".encode() for v in vals)
        assert len(new_header) == 110
        out += new_header
        out += name.encode() + b"\x00"
        out += b"\x00" * pad4(110 + namesize)
        out += data
        out += b"\x00" * pad4(len(data))
        off = data_start + filesize + pad4(filesize)
        if name == "TRAILER!!!":
            break
    assert replaced == set(replacements), (
        f"{src.name}: thiếu {set(replacements) - replaced} "
        "(binary guest không có trong initramfs — kiểm tra lại gói nguồn)"
    )
    # Chặn 512 byte cuối như cpio gốc (kernel bỏ qua phần đệm sau TRAILER).
    out += b"\x00" * ((512 - len(out) % 512) % 512)
    tmp = dst.with_suffix(dst.suffix + ".tmp")
    with open(tmp, "wb") as fh:
        with gzip.GzipFile(filename="", mode="wb", fileobj=fh, compresslevel=6, mtime=0) as gz:
            gz.write(bytes(out))
    tmp.replace(dst)
    print(f"{src.name} -> {dst.name}: {len(raw)} -> {len(out)} bytes (cpio), replaced={sorted(replaced)}")


def update_sha256sums(pkg: pathlib.Path, rel: str) -> None:
    sums_path = pkg / "SHA256SUMS"
    digest = hashlib.sha256((pkg / rel).read_bytes()).hexdigest()
    lines = [l for l in sums_path.read_text().splitlines() if l.split()[-1:] != [rel]] if sums_path.exists() else []
    lines.append(f"{digest}  {rel}")
    sums_path.write_text("\n".join(lines) + "\n")
    print(f"SHA256SUMS: {digest}  {rel}")


def main() -> int:
    parser = argparse.ArgumentParser(description="Đóng gói initramfs-root từ binary guest đã vá")
    parser.add_argument("--package-root", required=True, help="Thư mục gói nvx đã ghim (bản sao để sửa)")
    parser.add_argument("--bin-dir", required=True, help="Thư mục chứa nvx-init và nvx-managed-agent (musl)")
    parser.add_argument("--source-initramfs", default="guest/initramfs.cpio.gz")
    parser.add_argument("--output-initramfs", default="guest/initramfs-root.cpio.gz")
    args = parser.parse_args()

    pkg = pathlib.Path(args.package_root)
    bin_dir = pathlib.Path(args.bin_dir)
    src = pkg / args.source_initramfs
    if not src.is_file():
        print(f"LỖI: không tìm thấy {src}", file=sys.stderr)
        return 2
    replacements: dict[str, bytes] = {}
    for name in ("nvx-init", "nvx-managed-agent"):
        path = bin_dir / name
        if not path.is_file():
            print(f"LỖI: thiếu binary guest {path}", file=sys.stderr)
            return 2
        replacements[name] = path.read_bytes()

    repack(src, pkg / args.output_initramfs, replacements)
    update_sha256sums(pkg, args.output_initramfs)
    return 0


if __name__ == "__main__":
    sys.exit(main())
